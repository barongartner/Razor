#!/usr/bin/env python3
"""Razor subject track for auto reframe, runs on the render helper inside ~/cb (PyAV + numpy).

    ~/cb/bin/python subject.py <video> <out.json> [--rate 5]

Samples the video `rate` times a second at 128 px, scores every pixel by spectral residual
saliency (Hou and Zhang 2007) plus motion against the previous sample, with a soft centre
prior, and takes the weighted centre and spread of the strongest region as the subject box.
Boxes are smoothed over about a second so a crop can follow them without jitter. Writes
razor_analysis::formats::SubjectTrack JSON (normalized, upright) and prints PROGRESS lines.
No model download, no GPU; about 2 ms of numpy per sample.
"""
import argparse
import json
import os
import sys

# Same guard as transcribe.py: keep any MKL in ~/cb on the AVX code path (the i5-3550 has no
# AVX2 or AVX-512 and MKL has been seen dying there with SIGILL).
os.environ.setdefault("MKL_ENABLE_INSTRUCTIONS", "AVX")
os.environ.setdefault("MKL_CBWR", "AVX")

import av  # noqa: E402
import numpy as np  # noqa: E402


def box_blur(img, r):
    if r < 1:
        return img
    k = 2 * r + 1
    p = np.pad(img, r, mode="edge")
    c = np.cumsum(np.cumsum(p, axis=0), axis=1)
    c = np.pad(c, ((1, 0), (1, 0)))
    return (c[k:, k:] - c[:-k, k:] - c[k:, :-k] + c[:-k, :-k]) / (k * k)


def saliency(gray):
    f = np.fft.fft2(gray)
    amp = np.log(np.abs(f) + 1e-6)
    phase = np.angle(f)
    resid = amp - box_blur(amp, 1)
    s = np.abs(np.fft.ifft2(np.exp(resid + 1j * phase))) ** 2
    s = box_blur(box_blur(s, 2), 2)
    return s / (s.max() + 1e-9)


def smooth(values, sigma):
    v = np.asarray(values, dtype=np.float64)
    if len(v) < 3 or sigma <= 0:
        return v
    r = int(np.ceil(sigma * 3))
    k = np.exp(-0.5 * (np.arange(-r, r + 1) / sigma) ** 2)
    p = np.pad(v, r, mode="edge")
    return np.convolve(p, k / k.sum(), mode="valid")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("video")
    ap.add_argument("out")
    ap.add_argument("--rate", type=float, default=5.0)
    ap.add_argument("--size", type=int, default=128)
    args = ap.parse_args()

    c = av.open(args.video)
    st = c.streams.video[0]
    st.thread_type = "AUTO"
    dur = float(c.duration or 0) / 1e6 if c.duration else 0.0
    start = float(c.start_time or 0) / 1e6 if c.start_time else 0.0
    next_t = 0.0
    prev = None
    rows = []
    W = H = 0
    for frame in c.decode(st):
        if frame.pts is None:
            continue
        t = float(frame.pts * st.time_base) - start
        if t + 1e-6 < next_t:
            continue
        next_t = t + 1.0 / args.rate
        w0, h0 = frame.width, frame.height
        k = args.size / max(w0, h0)
        w, h = max(8, int(round(w0 * k / 2)) * 2), max(8, int(round(h0 * k / 2)) * 2)
        g = frame.reformat(width=w, height=h, format="gray").to_ndarray().astype(np.float32) / 255.0
        rot = int(getattr(frame, "rotation", 0) or 0)
        if rot % 360:
            # PyAV reports the display matrix angle counterclockwise; np.rot90 turns
            # counterclockwise for positive k.
            g = np.rot90(g, k=(rot // 90) % 4).copy()
        H, W = g.shape
        sal = saliency(g)
        if prev is not None and prev.shape == g.shape:
            mot = box_blur(np.abs(g - prev), 2)
            mot = mot / (mot.max() + 1e-9) if mot.max() > 0.02 else mot * 0
        else:
            mot = np.zeros_like(g)
        prev = g
        yy, xx = np.mgrid[0:H, 0:W]
        prior = np.exp(-0.5 * (((xx - W / 2) / (0.5 * W)) ** 2 + ((yy - H / 2) / (0.5 * H)) ** 2))
        s = (0.35 * sal + 0.65 * mot) * prior
        m = s.max()
        if m <= 1e-9:
            rows.append((t, 0.5, 0.5, 0.5, 0.5, 0.0))
            continue
        wgt = np.where(s >= 0.4 * m, s, 0.0)
        tot = wgt.sum()
        cx = (wgt * xx).sum() / tot
        cy = (wgt * yy).sum() / tot
        sx = np.sqrt((wgt * (xx - cx) ** 2).sum() / tot)
        sy = np.sqrt((wgt * (yy - cy) ** 2).sum() / tot)
        bw = min(1.0, max(0.08, 4.0 * sx / W))
        bh = min(1.0, max(0.08, 4.0 * sy / H))
        score = float(np.clip((m - s.mean()) / m, 0, 1)) * float(np.clip(1.2 - bw * bh, 0, 1))
        rows.append((t, (cx + 0.5) / W, (cy + 0.5) / H, bw, bh, score))
        if dur > 0:
            print("PROGRESS %.4f" % min(1.0, t / dur), flush=True)

    sig = args.rate * 0.8
    ts = [r[0] for r in rows]
    cx = smooth([r[1] for r in rows], sig)
    cy = smooth([r[2] for r in rows], sig)
    bw = smooth([r[3] for r in rows], sig)
    bh = smooth([r[4] for r in rows], sig)
    sc = smooth([r[5] for r in rows], sig)
    boxes = []
    for i, t in enumerate(ts):
        w, h = float(bw[i]), float(bh[i])
        x = float(np.clip(cx[i] - w / 2, 0, 1 - w))
        y = float(np.clip(cy[i] - h / 2, 0, 1 - h))
        boxes.append({"t": round(t, 3), "x": round(x, 4), "y": round(y, 4), "w": round(w, 4), "h": round(h, 4), "score": round(float(sc[i]), 3)})
    out = {"version": 1, "method": "saliency", "rate": args.rate, "width": int(W), "height": int(H), "boxes": boxes}
    tmp = args.out + ".tmp"
    with open(tmp, "w") as f:
        json.dump(out, f)
    os.replace(tmp, args.out)
    print("PROGRESS 1", flush=True)


if __name__ == "__main__":
    sys.exit(main())
