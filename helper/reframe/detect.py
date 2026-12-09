"""Auto Reframe subject detector. Runs on the render helper (CPU, onnxruntime).

Decodes a source range once with ffmpeg (upright, downscaled to --size on the long side, capped at
30 fps), then:
  - every frame: a cheap scene-cut score (thumbnail + histogram difference)
  - every sampled frame (--fps per second): YOLO pose -> person boxes with a head point, plus a
    saliency point (spectral residual + motion) for shots with nobody in them

Writes one JSON file (format: razor_reframe::SubjectAnalysis). Times are flicks
(705,600,000 per second) in source time; boxes are normalized 0..1 to the upright frame.
Progress goes to stdout as "PROGRESS <0..1>" lines; "STATUS <text>" lines say what it's doing.

  python detect.py --input clip.mp4 --out clip.json [--start 2.5] [--end 10] [--fps 5] [--size 640]
"""

import argparse
import json
import math
import os
import subprocess
import sys
import time

import numpy as np
import onnxruntime as ort

FLICKS = 705_600_000
HERE = os.path.dirname(os.path.abspath(__file__))


def say(kind, text):
    print(f"{kind} {text}", flush=True)


def probe(path):
    out = subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
         "stream=width,height,avg_frame_rate,r_frame_rate:stream_side_data=rotation:format=duration",
         "-of", "json", path],
        check=True, capture_output=True, text=True).stdout
    j = json.loads(out)
    s = j["streams"][0]
    rot = 0
    for sd in s.get("side_data_list", []) or []:
        if "rotation" in sd:
            rot = int(sd["rotation"])
    w, h = int(s["width"]), int(s["height"])
    if rot % 180 != 0:
        w, h = h, w

    def rate(v):
        try:
            a, b = v.split("/")
            return float(a) / float(b) if float(b) else 0.0
        except Exception:
            return 0.0

    fps = rate(s.get("avg_frame_rate", "0/0")) or rate(s.get("r_frame_rate", "0/0")) or 30.0
    dur = float(j.get("format", {}).get("duration", 0) or 0)
    return w, h, fps, dur, rot


def nms(boxes, scores, iou=0.6, limit=60):
    x1, y1 = boxes[:, 0] - boxes[:, 2] / 2, boxes[:, 1] - boxes[:, 3] / 2
    x2, y2 = boxes[:, 0] + boxes[:, 2] / 2, boxes[:, 1] + boxes[:, 3] / 2
    area = (x2 - x1) * (y2 - y1)
    order = scores.argsort()[::-1]
    keep = []
    while order.size and len(keep) < limit:
        i = order[0]
        keep.append(i)
        xx1 = np.maximum(x1[i], x1[order[1:]])
        yy1 = np.maximum(y1[i], y1[order[1:]])
        xx2 = np.minimum(x2[i], x2[order[1:]])
        yy2 = np.minimum(y2[i], y2[order[1:]])
        inter = np.clip(xx2 - xx1, 0, None) * np.clip(yy2 - yy1, 0, None)
        o = inter / (area[i] + area[order[1:]] - inter + 1e-9)
        order = order[1:][o < iou]
    return keep


class Detector:
    def __init__(self, model, threads, conf):
        so = ort.SessionOptions()
        so.intra_op_num_threads = threads
        so.inter_op_num_threads = 1
        so.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
        self.sess = ort.InferenceSession(model, so, providers=["CPUExecutionProvider"])
        self.inp = self.sess.get_inputs()[0].name
        self.conf = conf
        self.buf = None

    def __call__(self, rgb):
        h, w, _ = rgb.shape
        ph, pw = math.ceil(h / 32) * 32, math.ceil(w / 32) * 32
        if self.buf is None or self.buf.shape[2:] != (ph, pw):
            self.buf = np.full((1, 3, ph, pw), 114 / 255, dtype=np.float32)
        self.buf[0, :, :h, :w] = rgb.transpose(2, 0, 1).astype(np.float32) * (1 / 255)
        out = self.sess.run(None, {self.inp: self.buf})[0][0]  # (56, anchors)
        out = out.T
        keep = out[:, 4] > self.conf
        out = out[keep]
        if not len(out):
            return []
        idx = nms(out[:, :4], out[:, 4])
        dets = []
        for i in idx:
            cx, cy, bw, bh, sc = out[i, :5]
            k = out[i, 5:].reshape(-1, 3)
            kc = k[:, 2]
            if kc.min() < 0 or kc.max() > 1:  # raw logits: squash
                kc = 1 / (1 + np.exp(-kc))
            head = None
            sel = kc[:5] > 0.5  # nose, eyes, ears
            if sel.any():
                head = [round(float(k[:5, 0][sel].mean() / w), 4), round(float(k[:5, 1][sel].mean() / h), 4)]
            x0 = max(0.0, (cx - bw / 2) / w)
            y0 = max(0.0, (cy - bh / 2) / h)
            x1 = min(1.0, (cx + bw / 2) / w)
            y1 = min(1.0, (cy + bh / 2) / h)
            if x1 - x0 <= 0 or y1 - y0 <= 0:
                continue
            dets.append({
                "x": round(float(x0), 4), "y": round(float(y0), 4),
                "w": round(float(x1 - x0), 4), "h": round(float(y1 - y0), 4),
                "conf": round(float(sc), 3), "head": head,
            })
        return dets


def blur(a, n=2):
    for _ in range(n):
        a = (a + np.roll(a, 1, 0) + np.roll(a, -1, 0)) / 3
        a = (a + np.roll(a, 1, 1) + np.roll(a, -1, 1)) / 3
    return a


def small(rgb, width=64):
    """Mean-pooled float copy about `width` pixels wide (same channels)."""
    h, w = rgb.shape[:2]
    s = max(1, w // width)
    a = rgb[: h - h % s, : w - w % s].astype(np.float32)
    return a.reshape(a.shape[0] // s, s, a.shape[1] // s, s, *a.shape[2:]).mean(axis=(1, 3))


def small_gray(rgb, width=64):
    return small(rgb, width).mean(axis=2)


def norm(a):
    m = float(a.max())
    return a / m if m > 1e-9 else a


def saliency(c, prev):
    """Where the eye goes when nobody is in the shot: spectral residual (odd structure),
    color contrast against the frame's average (frequency-tuned) and motion against the previous
    sample, then the blob around the strongest peak. `c` is a small RGB float image, `prev` the
    previous sample's gray. Returns [x, y, w, h, strength] or None."""
    g = c.mean(axis=2)
    f = np.fft.fft2(g)
    loga = np.log(np.abs(f) + 1e-6)
    sr = np.abs(np.fft.ifft2(np.exp(loga - blur(loga, 1) + 1j * np.angle(f)))) ** 2
    sr = blur(sr, 2)
    cb = blur(np.stack([g, c[..., 0] - c[..., 1], (c[..., 0] + c[..., 1]) / 2 - c[..., 2]], axis=2), 1)
    ft = np.sqrt(((cb - cb.reshape(-1, 3).mean(axis=0)) ** 2).sum(axis=2))
    sal = norm(sr) + norm(ft)
    if prev is not None and prev.shape == g.shape:
        mot = np.clip(np.abs(g - prev) - np.median(np.abs(g - prev)) - 4, 0, None)  # minus global motion and noise
        if mot.max() > 1e-6:
            sal = sal + 2 * norm(blur(mot, 2))
    sal = blur(sal, 2)
    gh, gw = sal.shape
    yy, xx = np.mgrid[0:gh, 0:gw]
    # The blurs wrap around the edges, and people frame things away from the borders: drop a
    # thin border and lean gently toward the middle.
    sal[:2], sal[-2:], sal[:, :2], sal[:, -2:] = 0, 0, 0, 0
    sal = sal * np.exp(-(((xx + 0.5) / gw - 0.5) ** 2 + ((yy + 0.5) / gh - 0.5) ** 2) / (2 * 0.4 ** 2))
    py, px = np.unravel_index(int(sal.argmax()), sal.shape)
    near = ((xx - px) / gw) ** 2 + ((yy - py) / gh) ** 2 < 0.15 ** 2
    m = near & (sal >= 0.6 * sal.max())
    ys, xs = np.nonzero(m)
    if not len(xs):
        return None
    wts = sal[m]
    cx = float((xs * wts).sum() / wts.sum() + 0.5) / gw
    cy = float((ys * wts).sum() / wts.sum() + 0.5) / gh
    w = float(xs.max() - xs.min() + 1) / gw
    h = float(ys.max() - ys.min() + 1) / gh
    strength = float(sal.max() / (sal.mean() + 1e-9))
    return [round(cx, 4), round(cy, 4), round(w, 4), round(h, 4), round(strength, 3)]


def cut_features(rgb):
    t = rgb[::8, ::8]
    hist = np.concatenate([np.bincount((t[..., c] >> 4).ravel(), minlength=16) for c in range(3)]).astype(np.float32)
    hist /= hist.sum() / 3
    g = small_gray(rgb, 32)
    return hist, g


def find_cuts(scores, rate, min_gap=0.5):
    """A cut is a one-frame spike: much bigger than the frames around it (camera moves and
    whip pans stay high for several frames)."""
    cuts = []
    s = np.asarray(scores)
    last = -1e9
    for i in range(1, len(s)):
        around = np.concatenate([s[max(1, i - 3):i], s[i + 1:i + 4]])
        base = float(np.max(around)) if around.size else 0.0
        if s[i] > 0.22 and s[i] > 2.2 * base + 0.04 and (i - last) / rate >= min_gap:
            cuts.append(i)
            last = i
    return cuts


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--input", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--start", type=float, default=0.0)
    ap.add_argument("--end", type=float, default=0.0, help="0 = end of file")
    ap.add_argument("--fps", type=float, default=5.0, help="detector samples per second")
    ap.add_argument("--size", type=int, default=640, help="long side of the analysis frame")
    ap.add_argument("--decode-fps", type=float, default=30.0, help="cap on frames decoded per second (cut detection)")
    ap.add_argument("--model", default=os.path.join(HERE, "models", "yolo26n-pose.onnx"))
    ap.add_argument("--threads", type=int, default=4)
    ap.add_argument("--conf", type=float, default=0.3)
    ap.add_argument("--no-cuts", action="store_true")
    a = ap.parse_args()

    t_wall = time.time()
    sw, sh, src_fps, dur, rot = probe(a.input)
    start = max(0.0, a.start)
    end = a.end if a.end > 0 else dur
    if dur > 0:
        end = min(end, dur)
    span = max(0.0, end - start)
    k = a.size / max(sw, sh)
    W = max(2, int(round(sw * k / 2)) * 2)
    H = max(2, int(round(sh * k / 2)) * 2)
    rate = min(src_fps, a.decode_fps)
    step = max(1, int(round(rate / a.fps)))
    say("STATUS", f"probe {sw}x{sh} rot {rot} {src_fps:.3f} fps, analysing {start:.2f}..{end:.2f}s at {W}x{H}, {rate:.2f} fps, detector every {step} frames")

    det = Detector(a.model, a.threads, a.conf)
    det(np.zeros((H, W, 3), np.uint8))  # warm up

    cmd = ["ffmpeg", "-nostdin", "-v", "error", "-ss", f"{start:.6f}", "-i", a.input]
    if a.end > 0:
        cmd += ["-t", f"{span:.6f}"]
    cmd += ["-an", "-sn", "-dn", "-vf", f"fps={rate:.6f},scale={W}:{H}:flags=area,format=rgb24", "-f", "rawvideo", "-"]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, bufsize=W * H * 3 * 4)
    fsize = W * H * 3
    expect = max(1, int(span * rate))
    frames, scores, det_ms = [], [], []
    prev_hist = prev_g = prev_sal = None
    i = 0
    last_report = 0.0
    t_decode = 0.0
    buf = bytearray(fsize)
    view = memoryview(buf)
    while True:
        t0 = time.time()
        got = 0
        while got < fsize:
            n = proc.stdout.readinto(view[got:])
            if not n:
                break
            got += n
        t_decode += time.time() - t0
        if got < fsize:
            break
        rgb = np.frombuffer(buf, np.uint8).reshape(H, W, 3)
        if not a.no_cuts:
            hist, g = cut_features(rgb)
            if prev_hist is None:
                scores.append(0.0)
            else:
                hd = float(np.abs(hist - prev_hist).sum() / 6)
                bd = float(np.abs(g - prev_g).mean() / 255)
                scores.append(0.6 * hd + 1.6 * bd)
            prev_hist, prev_g = hist, g
        if i % step == 0:
            t1 = time.time()
            boxes = det(rgb)
            det_ms.append((time.time() - t1) * 1000)
            sc = small(rgb, 128)
            sal = saliency(sc, prev_sal)
            prev_sal = sc.mean(axis=2)
            t = start + i / rate
            frames.append({"t": int(round(t * FLICKS)), "boxes": boxes, "sal": sal})
        i += 1
        now = time.time()
        if now - last_report > 0.5:
            say("PROGRESS", f"{min(0.999, i / expect):.4f}")
            last_report = now
    proc.wait()
    if proc.returncode not in (0, None) and i == 0:
        say("STATUS", f"ffmpeg failed with exit {proc.returncode}")
        sys.exit(2)

    cuts = []
    if not a.no_cuts and scores:
        cuts = [int(round((start + c / rate) * FLICKS)) for c in find_cuts(scores, rate)]
    wall = time.time() - t_wall
    dm = np.asarray(det_ms) if det_ms else np.zeros(1)
    result = {
        "version": 1,
        "media": a.input,
        "width": sw,
        "height": sh,
        "fps": round(src_fps, 6),
        "decode_fps": round(rate, 6),
        "sample_fps": round(rate / step, 6),
        "start": int(round(start * FLICKS)),
        "end": int(round((start + i / rate) * FLICKS)),
        "detector": f"{os.path.basename(a.model).rsplit('.', 1)[0]} {W}x{H} onnxruntime cpu x{a.threads}",
        "frames": frames,
        "cuts": cuts,
        "cut_scores_max": round(float(max(scores)) if scores else 0.0, 4),
        "stats": {
            "frames_decoded": i,
            "frames_detected": len(frames),
            "detect_ms_mean": round(float(dm.mean()), 1),
            "detect_ms_p95": round(float(np.percentile(dm, 95)), 1),
            "decode_s": round(t_decode, 2),
            "wall_s": round(wall, 2),
            "realtime_x": round(span / wall, 3) if wall > 0 else 0,
        },
    }
    tmp = a.out + ".part"
    with open(tmp, "w") as f:
        json.dump(result, f, separators=(",", ":"))
    os.replace(tmp, a.out)
    say("PROGRESS", "1.0")
    say("STATUS", f"done: {len(frames)} samples, {len(cuts)} cuts, detector {dm.mean():.0f} ms/frame, {wall:.1f}s wall")


if __name__ == "__main__":
    main()
