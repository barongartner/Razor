"""Razor visual search worker. Talks a small binary protocol on stdin/stdout so Razor can drive it
over one SSH connection (no files left on the helper, no open ports).

Every message is one JSON line, optionally followed by a binary payload:

  -> {"op":"images","sizes":[n1,n2,...],"views":1|3}   then the JPEG bytes back to back
  <- {"op":"images","n":N,"views":V,"dim":D,"secs":s,"img_per_sec":r,"bad":[i,...]}
     then N*V*D float16 LE, image-major (views: whole frame, then the two end squares)
  -> {"op":"texts","texts":["a goalie save", ...]}
  <- {"op":"texts","n":N,"dim":D,"secs":s}  then N*D float32 LE
  -> {"op":"bye"}  (or EOF) ends the worker

On start it prints {"op":"ready","model":...,"key":...,"dim":...,"size":...,"logit_scale":...,
"load_secs":...}. Errors come back as {"op":"error","message":...} and the worker keeps going.

Image sessions run under `flock ~/razor-helper.lock` (Razor's job API adds that). The text-only
query server (`--towers text --idle 300`) is light (about 300 MB) and quits after `--idle` seconds
without a request, or as soon as the SSH connection drops.
"""

import argparse
import json
import os
import select
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import numpy as np  # noqa: E402
import clipcore  # noqa: E402


class Reader:
    """Buffered reads from fd 0 with an idle timeout on the next line."""

    def __init__(self):
        self.buf = bytearray()
        self.eof = False

    def _fill(self, timeout):
        if self.eof:
            return False
        if timeout is not None:
            r, _, _ = select.select([0], [], [], timeout)
            if not r:
                return None
        chunk = os.read(0, 1 << 20)
        if not chunk:
            self.eof = True
            return False
        self.buf += chunk
        return True

    def line(self, timeout=None):
        while True:
            i = self.buf.find(b"\n")
            if i >= 0:
                out = bytes(self.buf[:i])
                del self.buf[: i + 1]
                return out
            got = self._fill(timeout)
            if got is None:
                return None  # idle timeout
            if not got:
                return b""  # EOF

    def exact(self, n):
        while len(self.buf) < n:
            if not self._fill(None):
                raise EOFError(f"stream ended {n - len(self.buf)} bytes short")
        out = bytes(self.buf[:n])
        del self.buf[:n]
        return out


def send(header, payload=b""):
    out = sys.stdout.buffer
    out.write((json.dumps(header) + "\n").encode())
    if payload:
        out.write(payload)
    out.flush()


_LOCK_FD = None


def take_lock(path, wait_s, rd):
    """flock(2) the shared helper lock (same lock `flock ~/razor-helper.lock cmd` takes), but
    keep watching stdin while waiting: if Razor gives up or the SSH link drops, quit instead of
    running a job nobody is waiting for."""
    global _LOCK_FD
    import fcntl

    _LOCK_FD = os.open(path, os.O_RDWR | os.O_CREAT, 0o664)
    t0 = time.time()
    told = False
    while True:
        try:
            fcntl.flock(_LOCK_FD, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return
        except BlockingIOError:
            pass
        if not told:
            clipcore.log("waiting for the helper lock")
            told = True
        if time.time() - t0 > wait_s:
            clipcore.log(f"helper lock still busy after {wait_s:.0f}s")
            sys.exit(75)
        if rd._fill(2.0) is False:  # EOF: the client is gone
            clipcore.log("client went away while waiting for the lock")
            sys.exit(0)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default=clipcore.DEFAULT_MODEL)
    ap.add_argument("--towers", default="image,text")
    ap.add_argument("--fit", default="pad", choices=["pad", "crop", "squash"])
    ap.add_argument("--threads", type=int, default=4)
    ap.add_argument("--idle", type=float, default=0, help="quit after this many idle seconds (0 = never)")
    ap.add_argument("--batch", type=int, default=8)
    ap.add_argument("--lock", default="", help="hold this flock (the shared helper lock) while working")
    ap.add_argument("--lock-wait", type=float, default=3600)
    a = ap.parse_args()

    rd = Reader()
    if a.lock:
        take_lock(os.path.expanduser(a.lock), a.lock_wait, rd)

    towers = set(a.towers.split(","))
    need = (500 if "image" in towers else 0) + (350 if "text" in towers else 0)
    clipcore.wait_for_memory(need)
    t0 = time.time()
    d = clipcore.model_dir(a.model)
    meta = clipcore.load_meta(d)
    image = clipcore.ImageTower(d, a.threads, a.fit) if "image" in towers else None
    text = clipcore.TextTower(d, a.threads) if "text" in towers else None
    send({
        "op": "ready", "model": meta["id"], "key": os.path.basename(d.rstrip("/")), "dim": meta["dim"],
        "size": meta["size"], "logit_scale": meta["logit_scale"], "fit": a.fit, "towers": sorted(towers),
        "load_secs": round(time.time() - t0, 3), "pid": os.getpid(),
    })

    idle = a.idle if a.idle > 0 else None
    while True:
        raw = rd.line(idle)
        if raw is None:
            clipcore.log(f"idle for {a.idle:.0f}s, quitting")
            return
        if raw == b"":
            return
        raw = raw.strip()
        if not raw:
            continue
        try:
            msg = json.loads(raw)
        except ValueError as e:
            send({"op": "error", "message": f"bad header: {e}"})
            continue
        op = msg.get("op")
        if op == "bye":
            return
        if op == "images":
            sizes = [int(s) for s in msg.get("sizes", [])]
            blob = rd.exact(sum(sizes))
            if image is None:
                send({"op": "error", "message": "image tower not loaded"})
                continue
            views = 3 if int(msg.get("views", 1)) >= 3 else 1
            t = time.time()
            # Rows are image-major: image i, view v is row i * views + v.
            vecs = np.zeros((len(sizes) * views, meta["dim"]), dtype=np.float32)
            bad, arrays, idx, off = [], [], [], 0
            for i, s in enumerate(sizes):
                try:
                    vs = image.prepare(blob[off : off + s], views)
                    arrays.extend(vs)
                    idx.extend(i * views + v for v in range(views))
                except Exception as e:  # a broken frame must not sink the whole clip
                    clipcore.log(f"frame {i}: {e}")
                    bad.append(i)
                off += s
                if len(arrays) >= a.batch:
                    vecs[idx] = image.embed_arrays(arrays)
                    arrays, idx = [], []
            if arrays:
                vecs[idx] = image.embed_arrays(arrays)
            secs = time.time() - t
            send(
                {"op": "images", "n": len(sizes), "views": views, "dim": meta["dim"], "secs": round(secs, 3),
                 "img_per_sec": round(len(sizes) / max(secs, 1e-6), 2), "bad": bad},
                vecs.astype("<f2").tobytes(),
            )
        elif op == "texts":
            texts = [str(s) for s in msg.get("texts", [])]
            if text is None:
                send({"op": "error", "message": "text tower not loaded"})
                continue
            t = time.time()
            vecs = text.embed(texts)
            send({"op": "texts", "n": len(texts), "dim": meta["dim"], "secs": round(time.time() - t, 4)},
                 vecs.astype("<f4").tobytes())
        else:
            send({"op": "error", "message": f"unknown op {op!r}"})


if __name__ == "__main__":
    main()
