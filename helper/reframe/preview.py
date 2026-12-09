"""Before/after preview of an Auto Reframe, rendered on the render helper.

Reads a crop path (what razor-reframe's keyframes show at every frame) and draws, for each
frame, the original with the crop box (red) and the detector's people (green) next to the
reframed result. Writes an MP4 and a contact sheet PNG of a few moments.

  python preview.py --input clip.mp4 --rects rects.json [--analysis clip.json]
                    [--out preview.mp4] [--sheet sheet.png] [--sheet-times 0.5,2,4]

rects.json: {"start": <source secs of the first rect>, "fps": 30,
             "rects": [[source_secs, x, y, w, h], ...]}   (normalized to the upright frame)
"""

import argparse
import json
import subprocess

import numpy as np

FLICKS = 705_600_000


def interp_rect(rects, t):
    ts = rects[:, 0]
    i = int(np.searchsorted(ts, t, side="right"))
    if i <= 0:
        return rects[0, 1:]
    if i >= len(rects):
        return rects[-1, 1:]
    a, b = rects[i - 1], rects[i]
    k = (t - a[0]) / max(b[0] - a[0], 1e-9)
    # Keys hold across cuts: a big jump between two frames is a cut, not a pan.
    if abs(b[1] - a[1]) > 0.08 or abs(b[2] - a[2]) > 0.08:
        return a[1:] if k < 1 else b[1:]
    return a[1:] + (b[1:] - a[1:]) * k


def draw_box(img, x0, y0, x1, y1, color, th=3):
    h, w, _ = img.shape
    x0, x1 = int(max(0, min(w - 1, x0))), int(max(0, min(w - 1, x1)))
    y0, y1 = int(max(0, min(h - 1, y0))), int(max(0, min(h - 1, y1)))
    img[y0:y0 + th, x0:x1] = color
    img[max(0, y1 - th):y1, x0:x1] = color
    img[y0:y1, x0:x0 + th] = color
    img[y0:y1, max(0, x1 - th):x1] = color


def resize_nearest(img, w, h):
    ih, iw, _ = img.shape
    ys = np.clip((np.arange(h) + 0.5) * ih / h, 0, ih - 1).astype(int)
    xs = np.clip((np.arange(w) + 0.5) * iw / w, 0, iw - 1).astype(int)
    return img[ys][:, xs]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--input", required=True)
    ap.add_argument("--rects", required=True)
    ap.add_argument("--analysis")
    ap.add_argument("--out", default="preview.mp4")
    ap.add_argument("--sheet", default="sheet.png")
    ap.add_argument("--sheet-times", default="")
    ap.add_argument("--height", type=int, default=540)
    a = ap.parse_args()

    spec = json.load(open(a.rects))
    rects = np.asarray(spec["rects"], dtype=np.float64)
    start, fps = float(spec["start"]), float(spec.get("fps", 30))
    end = rects[-1, 0] + 1 / fps
    boxes = {}
    if a.analysis:
        an = json.load(open(a.analysis))
        boxes = {f["t"] / FLICKS: f["boxes"] for f in an["frames"]}
        btimes = np.asarray(sorted(boxes))

    probe = json.loads(subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                                       "stream=width,height:stream_side_data=rotation", "-of", "json", a.input],
                                      capture_output=True, text=True, check=True).stdout)["streams"][0]
    sw, sh = probe["width"], probe["height"]
    for sd in probe.get("side_data_list", []) or []:
        if "rotation" in sd and int(sd["rotation"]) % 180:
            sw, sh = sh, sw
    H = a.height
    W = int(round(sw * H / sh / 2)) * 2
    cr = rects[0]
    ow = int(round(H * (cr[3] * sw) / (cr[4] * sh) / 2)) * 2  # output panel width at the same height

    dec = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-ss", f"{start:.6f}", "-i", a.input, "-t", f"{end - start:.6f}",
                            "-an", "-vf", f"fps={fps},scale={W}:{H}:flags=area,format=rgb24", "-f", "rawvideo", "-"],
                           stdout=subprocess.PIPE)
    enc = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{W + ow}x{H}",
                            "-r", f"{fps}", "-i", "-", "-c:v", "libx264", "-preset", "veryfast", "-crf", "22", "-pix_fmt", "yuv420p", a.out],
                           stdin=subprocess.PIPE)
    want = [float(x) for x in a.sheet_times.split(",") if x.strip()]
    if not want:
        want = list(np.linspace(start + 0.2, end - 0.2, 6))
    sheet = {}
    n = 0
    size = W * H * 3
    while True:
        buf = dec.stdout.read(size)
        if len(buf) < size:
            break
        t = start + n / fps
        n += 1
        frame = np.frombuffer(buf, np.uint8).reshape(H, W, 3).copy()
        x, y, w, h = interp_rect(rects, t)
        crop = frame[int(max(0, y * H)):int(min(H, (y + h) * H)), int(max(0, x * W)):int(min(W, (x + w) * W))]
        out = resize_nearest(crop if crop.size else frame, ow, H)
        if boxes:
            bt = btimes[np.argmin(np.abs(btimes - t))]
            if abs(bt - t) < 0.25:
                for b in boxes[bt]:
                    draw_box(frame, b["x"] * W, b["y"] * H, (b["x"] + b["w"]) * W, (b["y"] + b["h"]) * H, (60, 220, 60), 2)
        draw_box(frame, x * W, y * H, (x + w) * W, (y + h) * H, (255, 40, 40), 4)
        panel = np.concatenate([frame, out], axis=1)
        enc.stdin.write(panel.tobytes())
        for s in want:
            if s not in sheet and t >= s:
                sheet[s] = panel
    enc.stdin.close()
    enc.wait()
    dec.wait()
    if sheet:
        rows = [sheet[s] for s in want if s in sheet]
        img = np.concatenate(rows, axis=0)
        img = resize_nearest(img, img.shape[1] // 2, img.shape[0] // 2)
        p = subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{img.shape[1]}x{img.shape[0]}",
                              "-i", "-", "-frames:v", "1", a.sheet], stdin=subprocess.PIPE)
        p.communicate(img.tobytes())
    print(f"preview: {n} frames, sheet rows at {[round(s, 2) for s in want if s in sheet]}")


if __name__ == "__main__":
    main()
