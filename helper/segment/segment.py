#!/usr/bin/env python3
"""Razor AI masks on the render helper.

Person matting (Robust Video Matting, MobileNetV3, ONNX on the CPU), object masks from clicks
(MobileSAM, ONNX, tracked through the clip with optical flow and re-prompted every frame) and
matte refinement (temporal smoothing, edge smoothing, levels, grow/shrink, feather, invert).

  segment.py run <job dir> [out]   run job.json in that folder (the model is skipped when raw/ is
                                   already done), refine into <out>/ using <out>.json
  segment.py overlay <job dir> <out> <dest> <frame>...   check pictures of a finished matte
  segment.py score <job dir> <out> <mask video>          IoU against a ground-truth mask
  segment.py bench <video> [secs]  seconds per frame for every model at 540p and 1080p
  segment.py fetch-models [--ncnn] download the models into ~/razor/segment/models

The Rust side (crates/razor-segment) writes job.json, copies the cut source next to it, starts
this script under `flock ~/razor-helper.lock`, polls progress.json and copies <out>/ back.
Output format: see crates/razor-segment/src/matte.rs (manifest.json plus 1.png, 2.png, ...).
"""

import json
import math
import os
import resource
import sys
import time

import av
import cv2
import numpy as np
import onnxruntime as ort

FLICKS = 705_600_000
ROOT = os.path.expanduser("~/razor/segment")
MODELS = os.path.join(ROOT, "models")
MODEL_URLS = {
    "rvm_mobilenetv3_fp32.onnx": "https://github.com/PeterL1n/RobustVideoMatting/releases/download/v1.0.0/rvm_mobilenetv3_fp32.onnx",
    "mobile_sam_image_encoder.onnx": "https://huggingface.co/Acly/MobileSAM/resolve/main/mobile_sam_image_encoder.onnx",
    "sam_mask_decoder_multi.onnx": "https://huggingface.co/Acly/MobileSAM/resolve/main/sam_mask_decoder_multi.onnx",
}
# Optional: RVM for ncnn (backend "ncnn-vulkan" or "ncnn-cpu", needs `pip install ncnn`).
# Measured slower than onnxruntime on the helper (0.72 s vs 0.27 s per 1080p frame on the
# HD 8570), so it isn't the default. `segment.py fetch-models --ncnn` gets these.
NCNN_URLS = {
    "ncnn/rvm_mobilenetv3.ncnn.param": "https://raw.githubusercontent.com/nihui/ncnn-android-rvm/master/app/src/main/assets/rvm_mobilenetv3.ncnn.param",
    "ncnn/rvm_mobilenetv3.ncnn.bin": "https://raw.githubusercontent.com/nihui/ncnn-android-rvm/master/app/src/main/assets/rvm_mobilenetv3.ncnn.bin",
}
THREADS = int(os.environ.get("RAZOR_SEG_THREADS", "4"))
# Negative clicks SAM gets around the tracked object on every frame (0 turns them off).
RING_POINTS = int(os.environ.get("RAZOR_SEG_RING", "4"))
cv2.setNumThreads(THREADS)


class Cancelled(Exception):
    pass


def session(name):
    so = ort.SessionOptions()
    so.intra_op_num_threads = THREADS
    so.inter_op_num_threads = 1
    so.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
    so.add_session_config_entry("session.intra_op.allow_spinning", "0")
    return ort.InferenceSession(os.path.join(MODELS, name), so, providers=["CPUExecutionProvider"])


def peak_rss_mb():
    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1024.0


def fmt_secs(s):
    s = int(round(s))
    return f"{s // 60}m {s % 60}s" if s >= 60 else f"{s}s"


# ---------------------------------------------------------------------------------------------
# Job folder, progress and cancel


class Job:
    def __init__(self, folder):
        self.dir = os.path.abspath(folder)
        with open(os.path.join(self.dir, "job.json")) as f:
            self.spec = json.load(f)
        self.raw_dir = os.path.join(self.dir, "raw")
        self.t0 = time.time()
        self.last_write = 0.0
        self.last_log = 0.0
        # Stage weights for the overall percentage: model work dominates.
        self.weights = {"decode": 0.08, "model": 0.82, "refine": 0.10}
        if self.spec["kind"] == "person":
            self.weights = {"decode": 0.0, "model": 0.9, "refine": 0.1}
        self.state = {"stage": "starting", "done": 0, "total": 0, "pct": 0.0}

    def check_cancel(self):
        if os.path.exists(os.path.join(self.dir, "cancel")):
            raise Cancelled()

    def write_progress(self, force=False, **extra):
        now = time.time()
        if not force and now - self.last_write < 0.5:
            return
        self.last_write = now
        st = dict(self.state)
        st.update(extra)
        st["elapsed"] = round(now - self.t0, 2)
        st["peak_rss_mb"] = round(peak_rss_mb(), 1)
        tmp = os.path.join(self.dir, "progress.json.tmp")
        with open(tmp, "w") as f:
            json.dump(st, f)
        os.replace(tmp, os.path.join(self.dir, "progress.json"))

    def step(self, stage, done, total, verb, sec_per_frame=None):
        self.check_cancel()
        before = 0.0
        for k in ("decode", "model", "refine"):
            if k == stage:
                break
            before += self.weights[k]
        frac = done / total if total else 0.0
        pct = min(99.0, 100.0 * (before + self.weights[stage] * frac))
        eta = (total - done) * sec_per_frame if sec_per_frame else None
        self.state.update(stage=stage, done=done, total=total, pct=round(pct, 1))
        if sec_per_frame is not None:
            self.state["sec_per_frame"] = round(sec_per_frame, 4)
        if eta is not None:
            self.state["eta"] = round(eta, 1)
        self.write_progress(force=(done == total))
        now = time.time()
        if now - self.last_log > 2.0 or done == total:
            self.last_log = now
            extra = f", {sec_per_frame:.3f} s/frame" if sec_per_frame else ""
            extra += f", eta {fmt_secs(eta)}" if eta else ""
            print(f"{verb} frame {done}/{total}{extra} {{\"pct\":{int(pct)}}}", flush=True)


# ---------------------------------------------------------------------------------------------
# Decoding the cut source


def proc_size(w, h, max_size):
    long = max(w, h)
    k = min(1.0, max_size / long) if max_size else 1.0
    return max(2, int(round(w * k / 2)) * 2), max(2, int(round(h * k / 2)) * 2)


def decode(spec, folder, preroll=0.0):
    """Yield (index or None for pre-roll, source seconds, upright RGB uint8 at processing size).

    Source seconds = packet pts in the cut (written with -copyts -start_at_zero) minus
    spec.pts_offset, so 0 is the first frame of the original video stream.
    """
    c = av.open(os.path.join(folder, spec["input"]))
    try:
        vs = c.streams.video[0]
        vs.thread_type = "AUTO"
        num, den = spec["rate"]
        half = 0.5 * den / num
        start, end = spec["start"], spec["end"]
        off = spec.get("pts_offset", 0.0)
        rot = int(spec.get("rotation", 0)) % 360
        size = None
        idx = 0
        for frame in c.decode(vs):
            if frame.time is None:
                continue
            t = frame.time - off
            if t < start - half - preroll:
                continue
            if t >= end - half:
                break
            img = frame.to_ndarray(format="rgb24")
            if rot:
                img = np.ascontiguousarray(np.rot90(img, k=-(rot // 90)))
            if size is None:
                size = proc_size(img.shape[1], img.shape[0], spec.get("max_size", 1920))
            if (img.shape[1], img.shape[0]) != size:
                img = cv2.resize(img, size, interpolation=cv2.INTER_AREA)
            if t < start - half:
                yield None, t, img
            else:
                yield idx, t, img
                idx += 1
    finally:
        c.close()


def count_frames(spec, folder):
    """Frames in [start, end) without decoding pictures (packet timestamps only)."""
    c = av.open(os.path.join(folder, spec["input"]))
    try:
        vs = c.streams.video[0]
        num, den = spec["rate"]
        half = 0.5 * den / num
        off = spec.get("pts_offset", 0.0)
        n = 0
        for p in c.demux(vs):
            if p.pts is None:
                continue
            t = float(p.pts * vs.time_base) - off
            if spec["start"] - half <= t < spec["end"] - half:
                n += 1
        return n
    finally:
        c.close()


def write_png(path, a):
    cv2.imwrite(path, a, [cv2.IMWRITE_PNG_COMPRESSION, 3])


# ---------------------------------------------------------------------------------------------
# Person matting: Robust Video Matting


def rvm_ratio(w, h, spec):
    r = (spec.get("person") or {}).get("downsample_ratio")
    if r:
        return float(r)
    # The RVM authors use 0.25 at 1080p and 0.375 at 720p: keep the backbone near 512 px.
    return min(1.0, 512.0 / max(w, h))


class RvmOnnx:
    """RVM MobileNetV3 on the CPU through onnxruntime (the official ONNX export)."""

    name = "rvm_mobilenetv3_fp32.onnx (onnxruntime cpu)"

    def __init__(self, spec, model="rvm_mobilenetv3_fp32.onnx"):
        self.sess = session(model)
        self.spec = spec
        self.rec = [np.zeros((1, 1, 1, 1), np.float32)] * 4
        self.ratio = None

    def __call__(self, img):
        h, w = img.shape[:2]
        if self.ratio is None:
            self.ratio = rvm_ratio(w, h, self.spec)
        src = img.transpose(2, 0, 1)[None].astype(np.float32) * (1.0 / 255.0)
        out = self.sess.run(["pha", "r1o", "r2o", "r3o", "r4o"], {
            "src": src, "r1i": self.rec[0], "r2i": self.rec[1], "r3i": self.rec[2], "r4i": self.rec[3],
            "downsample_ratio": np.array([self.ratio], np.float32),
        })
        self.rec = out[1:]
        return out[0][0, 0]


class RvmNcnn:
    """RVM MobileNetV3 through ncnn, on the helper's HD 8570 over Vulkan (or the CPU). Model and
    pre/post-processing follow ncnn's examples/rvm.cpp (pnnx export from nihui/ncnn-android-rvm,
    refiner fp16 overflow fixed in the .param). Backbone at 512 px on the long side, deep
    guided-filter refiner at full size, recurrent state carried frame to frame."""

    def __init__(self, gpu=True, fp16=True):
        import ncnn
        self.ncnn = ncnn
        self.gpu = gpu and ncnn.get_gpu_count() > 0
        self.name = "rvm_mobilenetv3.ncnn (" + (ncnn.get_gpu_info(0).device_name() if self.gpu else "cpu") + ")"
        self.net = ncnn.Net()
        # Options only take effect before the model loads.
        self.net.opt.use_vulkan_compute = self.gpu
        self.net.opt.num_threads = THREADS
        if not fp16:
            self.net.opt.use_fp16_storage = False
            self.net.opt.use_fp16_packed = False
            self.net.opt.use_fp16_arithmetic = False
        d = os.path.join(MODELS, "ncnn")
        self.net.load_param(os.path.join(d, "rvm_mobilenetv3.ncnn.param"))
        self.net.load_model(os.path.join(d, "rvm_mobilenetv3.ncnn.bin"))
        self.rec = None
        self.ratio = None

    @staticmethod
    def chw(a):
        return np.ascontiguousarray(a.transpose(2, 0, 1), dtype=np.float32) * np.float32(1.0 / 255.0)

    def __call__(self, img):
        S, T = 16, 512
        h, w = img.shape[:2]
        down = max(w, h) > T
        pad = (114, 114, 114)
        if down:
            if w > h:
                scale = T / w
                w2, h2 = T, int(h * scale)
            else:
                scale = T / h
                w2, h2 = int(w * scale), T
            small = cv2.resize(img, (w2, h2), interpolation=cv2.INTER_LINEAR)
            wp, hp = (w2 + S - 1) // S * S - w2, (h2 + S - 1) // S * S - h2
            small = cv2.copyMakeBorder(small, hp // 2, hp - hp // 2, wp // 2, wp - wp // 2, cv2.BORDER_CONSTANT, value=pad)
            if w > h:
                wpad, hpad = 0, int(small.shape[0] / scale) - h
            else:
                wpad, hpad = int(small.shape[1] / scale) - w, 0
            full = cv2.copyMakeBorder(img, hpad // 2, hpad - hpad // 2, wpad // 2, wpad - wpad // 2, cv2.BORDER_CONSTANT, value=pad)
        else:
            wpad, hpad = (w + S - 1) // S * S - w, (h + S - 1) // S * S - h
            full = cv2.copyMakeBorder(img, hpad // 2, hpad - hpad // 2, wpad // 2, wpad - wpad // 2, cv2.BORDER_CONSTANT, value=pad)
            small = full
        self.ratio = small.shape[1] / full.shape[1]
        sh, sw = small.shape[:2]
        if self.rec is None or self.rec[0].shape[1:] != (sh // 2, sw // 2):
            self.rec = [np.zeros((c, sh // s, sw // s), np.float32) for c, s in ((16, 2), (20, 4), (40, 8), (64, 16))]
        # ncnn.Mat(numpy) borrows the array's memory: every array and Mat has to outlive the
        # extractor, or ncnn reads freed memory (that segfaulted).
        arrays = [self.chw(full), self.chw(small)] + [np.ascontiguousarray(r) for r in self.rec]
        mats = [self.ncnn.Mat(a) for a in arrays]
        ex = self.net.create_extractor()
        for i, m in enumerate(mats):
            ex.input(f"in{i}", m)
        _, pha = ex.extract("out3" if down else "out1")
        a = np.array(pha).reshape(full.shape[0], full.shape[1]).copy()
        self.rec = [np.array(ex.extract(f"out{7 + i}")[1]).reshape(r.shape).copy() for i, r in enumerate(self.rec)]
        del ex, mats, arrays
        return a[hpad // 2:hpad // 2 + h, wpad // 2:wpad // 2 + w]


def rvm_backend(spec):
    b = (spec.get("person") or {}).get("backend", os.environ.get("RAZOR_SEG_RVM", "onnx"))
    if b == "ncnn-vulkan":
        return RvmNcnn(gpu=True)
    if b == "ncnn-cpu":
        return RvmNcnn(gpu=False)
    return RvmOnnx(spec)


def run_person(job):
    spec = job.spec
    rvm = rvm_backend(spec)
    total = count_frames(spec, job.dir)
    times = []
    size = None
    t_model = 0.0
    n_model = 0
    os.makedirs(job.raw_dir, exist_ok=True)
    for idx, t, img in decode(spec, job.dir, preroll=float(spec.get("preroll", 1.0))):
        job.check_cancel()
        if size is None:
            size = (img.shape[1], img.shape[0])
        t1 = time.time()
        pha = rvm(img)
        t_model += time.time() - t1
        n_model += 1
        if idx is None:
            continue
        a = np.clip(pha * 255.0 + 0.5, 0, 255).astype(np.uint8)
        write_png(os.path.join(job.raw_dir, f"{idx + 1}.png"), a)
        times.append(t)
        job.step("model", idx + 1, max(total, idx + 1), "Matting", t_model / n_model)
    return {
        "times": times,
        "size": size,
        "model": rvm.name,
        "model_sec_per_frame": t_model / max(1, n_model),
        "downsample_ratio": rvm.ratio,
    }


# ---------------------------------------------------------------------------------------------
# Object masks: MobileSAM per frame, tracked with DIS optical flow


class Sam:
    def __init__(self, encoder="mobile_sam_image_encoder.onnx"):
        self.encoder = encoder
        self.enc = session(encoder)
        self.dec = session("sam_mask_decoder_multi.onnx")
        self.t_enc = 0.0
        self.t_dec = 0.0
        self.n = 0

    def segment(self, img, pos, neg, box=None, roi=None):
        """Masks for one frame. Points and box in image pixels. `roi` = (x0, y0, x1, y1) crops
        the frame first so a small object gets the encoder's full 1024 px. Returns (logits for
        the 4 decoder masks at image size, predicted IoUs)."""
        h, w = img.shape[:2]
        x0 = y0 = 0
        if roi is not None:
            x0, y0, x1, y1 = roi
            img = img[y0:y1, x0:x1]
        ch, cw = img.shape[:2]
        k = 1024.0 / max(cw, ch)
        r = cv2.resize(img, (int(round(cw * k)), int(round(ch * k))), interpolation=cv2.INTER_AREA if k < 1 else cv2.INTER_LINEAR)
        t1 = time.time()
        emb = self.enc.run(None, {"input_image": r.astype(np.float32)})[0]
        t2 = time.time()
        coords, labels = [], []
        for p in pos:
            coords.append(p)
            labels.append(1)
        for p in neg:
            coords.append(p)
            labels.append(0)
        if box is not None:
            coords += [[box[0], box[1]], [box[2], box[3]]]
            labels += [2, 3]
        else:
            coords.append([0.0, 0.0])
            labels.append(-1)
        c = (np.array(coords, np.float32) - np.array([x0, y0], np.float32)) * k
        masks, iou, _low = self.dec.run(None, {
            "image_embeddings": emb,
            "point_coords": c[None],
            "point_labels": np.array(labels, np.float32)[None],
            "mask_input": np.zeros((1, 1, 256, 256), np.float32),
            "has_mask_input": np.zeros(1, np.float32),
            "orig_im_size": np.array([ch, cw], np.float32),
        })
        self.t_enc += t2 - t1
        self.t_dec += time.time() - t2
        self.n += 1
        masks = masks[0]
        if roi is not None:
            full = np.full((masks.shape[0], h, w), -20.0, np.float32)
            full[:, y0:y0 + ch, x0:x0 + cw] = masks
            masks = full
        return masks, iou[0]


def sigmoid_u8(logits):
    return (255.0 / (1.0 + np.exp(-np.clip(logits, -30, 30)))).astype(np.uint8)


def iou(a, b):
    inter = np.count_nonzero(a & b)
    union = np.count_nonzero(a | b)
    return inter / union if union else 0.0


def ring_points(mask, n=6):
    """Up to n points just outside a binary mask, spread around it: negative clicks that stop
    SAM from spilling into whatever touches the object (the next bar, the wall behind)."""
    ys, xs = np.nonzero(mask)
    if len(xs) == 0:
        return []
    size = max(xs.max() - xs.min(), ys.max() - ys.min()) + 1
    d1, d2 = max(3.0, 0.10 * size), max(6.0, 0.20 * size)
    dist = cv2.distanceTransform((~mask).astype(np.uint8), cv2.DIST_L2, 5)
    ring = (dist > d1) & (dist < d2)
    ry, rx = np.nonzero(ring)
    if len(rx) == 0:
        return []
    cx, cy = xs.mean(), ys.mean()
    ang = np.arctan2(ry - cy, rx - cx)
    pts = []
    for k in range(n):
        lo, hi = -np.pi + 2 * np.pi * k / n, -np.pi + 2 * np.pi * (k + 1) / n
        sel = np.nonzero((ang >= lo) & (ang < hi))[0]
        if len(sel):
            j = sel[len(sel) // 2]
            pts.append((float(rx[j]), float(ry[j])))
    return pts


def interior_points(mask, n=3):
    """Up to n points well inside a binary mask (distance transform peaks, spread apart)."""
    dt = cv2.distanceTransform(mask.astype(np.uint8), cv2.DIST_L2, 5)
    pts = []
    for _ in range(n):
        y, x = np.unravel_index(np.argmax(dt), dt.shape)
        d = dt[y, x]
        if d < 2.0 or (pts and d < 0.35 * pts[0][2]):
            break
        pts.append((x, y, d))
        cv2.circle(dt, (int(x), int(y)), int(max(3, d * 1.5)), 0, -1)
    return [(x, y) for x, y, _ in pts]


class Tracker:
    """Carries the mask from one frame to the next: warp the last mask with optical flow, prompt
    SAM with its box and interior points (plus the user's negative clicks, carried by the flow),
    and keep the SAM mask that agrees with the warped one. If none agrees, coast on the warp."""

    def __init__(self, sam, w, h):
        self.sam = sam
        self.w, self.h = w, h
        self.k = min(1.0, 640.0 / max(w, h))
        self.sw, self.sh = int(round(w * self.k)), int(round(h * self.k))
        self.dis = cv2.DISOpticalFlow_create(cv2.DISOPTICAL_FLOW_PRESET_MEDIUM)
        gx, gy = np.meshgrid(np.arange(self.sw, dtype=np.float32), np.arange(self.sh, dtype=np.float32))
        self.grid = (gx, gy)
        self.t_flow = 0.0

    def small_gray(self, img):
        return cv2.cvtColor(cv2.resize(img, (self.sw, self.sh), interpolation=cv2.INTER_AREA), cv2.COLOR_RGB2GRAY)

    def small(self, a):
        return cv2.resize(a, (self.sw, self.sh), interpolation=cv2.INTER_AREA)

    def first(self, img, pos, neg, box):
        masks, ious = self.sam.segment(img, pos, neg, box)
        if box is None and len(pos) == 1 and not neg:
            sel = 1 + int(np.argmax(ious[1:]))  # one click is ambiguous: best of the multimask outputs
        else:
            sel = 0
        # Drop specks that aren't under a click or inside the box.
        hint = np.zeros((self.h, self.w), bool)
        for x, y in pos:
            hint[int(np.clip(y, 0, self.h - 1)), int(np.clip(x, 0, self.w - 1))] = True
        if box is not None:
            x0, y0, x1, y1 = (int(round(v)) for v in box)
            hint[max(0, y0):y1, max(0, x0):x1] = True
        keep = self.clean(masks[sel] > 0, hint)
        return sigmoid_u8(masks[sel]) * cv2.dilate(keep.astype(np.uint8), np.ones((9, 9), np.uint8))

    def move_clicks(self, clicks, flow):
        """Carry the user's clicks (x, y, include) along with the picture."""
        out = []
        for (x, y, inc) in clicks:
            sx, sy = int(np.clip(x * self.k, 0, self.sw - 1)), int(np.clip(y * self.k, 0, self.sh - 1))
            fx, fy = flow[sy, sx]
            out.append((x - fx / self.k, y - fy / self.k, inc))
        return out

    def next(self, img, prev_img_gray, prev_alpha, clicks, use_sam=True):
        cur = self.small_gray(img)
        t1 = time.time()
        flow = self.dis.calc(cur, prev_img_gray, None)  # cur pixel -> where it was in prev
        self.t_flow += time.time() - t1
        gx, gy = self.grid
        new_clicks = self.move_clicks(clicks, flow)
        if not use_sam:
            # Between SAM frames (stride > 1): move the full-size matte with the flow.
            fx = cv2.resize(flow[..., 0], (self.w, self.h), interpolation=cv2.INTER_LINEAR) / self.k
            fy = cv2.resize(flow[..., 1], (self.w, self.h), interpolation=cv2.INTER_LINEAR) / self.k
            if not hasattr(self, "full_grid"):
                X, Y = np.meshgrid(np.arange(self.w, dtype=np.float32), np.arange(self.h, dtype=np.float32))
                self.full_grid = (X, Y)
            X, Y = self.full_grid
            a = cv2.remap(prev_alpha, X + fx, Y + fy, cv2.INTER_LINEAR, borderValue=0)
            return a, cur, new_clicks, "flow"
        prev_small = self.small(prev_alpha).astype(np.float32)
        warp = cv2.remap(prev_small, gx + flow[..., 0], gy + flow[..., 1], cv2.INTER_LINEAR, borderValue=0)
        wb = warp > 127
        area = np.count_nonzero(wb)
        if area < 0.0002 * self.sw * self.sh:
            return np.zeros((self.h, self.w), np.uint8), cur, new_clicks, "lost"
        ys, xs = np.nonzero(wb)
        bx0, bx1, by0, by1 = xs.min(), xs.max(), ys.min(), ys.max()
        mx, my = 0.08 * (bx1 - bx0) + 3, 0.08 * (by1 - by0) + 3
        box = [max(0, bx0 - mx) / self.k, max(0, by0 - my) / self.k, min(self.sw - 1, bx1 + mx) / self.k, min(self.sh - 1, by1 + my) / self.k]
        pos = [(x / self.k, y / self.k) for x, y in interior_points(wb, 3)]
        neg = [(x / self.k, y / self.k) for x, y in ring_points(wb, RING_POINTS)]
        # The user's own clicks, carried by the flow: includes that are still on the object
        # keep thin parts (a guitar neck) that interior points miss; excludes that are still
        # off it keep out what the user took away.
        for (x, y, inc) in new_clicks:
            sx, sy = int(x * self.k), int(y * self.k)
            if 0 <= sx < self.sw and 0 <= sy < self.sh and bool(wb[sy, sx]) == inc:
                (pos if inc else neg).append((x, y))
        # Crop to the object when it is small: the encoder sees it at up to 1024 px.
        roi = None
        bw, bh = box[2] - box[0], box[3] - box[1]
        side = max(bw, bh) * 2.0
        if side < 0.7 * max(self.w, self.h):
            side = max(side, 0.35 * max(self.w, self.h))
            cx, cy = (box[0] + box[2]) / 2, (box[1] + box[3]) / 2
            x0 = int(np.clip(cx - side / 2, 0, max(0, self.w - side)))
            y0 = int(np.clip(cy - side / 2, 0, max(0, self.h - side)))
            roi = (x0, y0, int(min(self.w, x0 + side)), int(min(self.h, y0 + side)))
        masks, ious = self.sam.segment(img, pos, neg, box, roi)
        # Mask 0 is SAM's answer for a box plus several points; 1 to 3 are its guesses for a
        # single ambiguous click. Take 0 unless it disagrees with where the object went.
        best, best_score, best_iou, best_clean = None, -1e9, 0.0, None
        for i in range(masks.shape[0]):
            mb = self.clean(self.small((masks[i] > 0).astype(np.uint8) * 255) > 127, wb)
            j = iou(mb, wb)
            # Objects don't change size much between frames: punish masks that suddenly grow
            # or shrink (a leak into the background, or half the object).
            ratio = (np.count_nonzero(mb) + 1) / (area + 1)
            score = j + 0.05 * float(ious[i]) - 0.5 * abs(math.log(ratio)) + (0.15 if i == 0 else 0.0)
            if score > best_score:
                best, best_score, best_iou, best_clean = i, score, j, mb
        if best_iou < 0.6:
            keep = cv2.resize(wb.astype(np.uint8) * 255, (self.w, self.h), interpolation=cv2.INTER_LINEAR)
            return keep, cur, new_clicks, "coast"
        # Soft SAM edge, but only around the parts kept (no specks elsewhere in the frame).
        support = cv2.dilate(best_clean.astype(np.uint8), np.ones((5, 5), np.uint8))
        support = cv2.resize(support, (self.w, self.h), interpolation=cv2.INTER_NEAREST)
        return sigmoid_u8(masks[best]) * support, cur, new_clicks, "sam"

    @staticmethod
    def clean(mask, ref):
        """Keep only the connected parts of `mask` that touch `ref` (the warped last mask)."""
        n, lab = cv2.connectedComponents(mask.astype(np.uint8), connectivity=8)
        if n <= 2:
            return mask
        keep = np.unique(lab[ref & mask])
        keep = keep[keep > 0]
        if keep.size == 0:
            return mask
        return np.isin(lab, keep)


def run_object(job):
    spec = job.spec
    obj = spec["object"]
    frames_dir = os.path.join(job.dir, "frames")
    os.makedirs(frames_dir, exist_ok=True)
    os.makedirs(job.raw_dir, exist_ok=True)
    total = count_frames(spec, job.dir)
    times = []
    size = None
    for idx, t, img in decode(spec, job.dir):
        cv2.imwrite(os.path.join(frames_dir, f"{idx + 1}.jpg"), cv2.cvtColor(img, cv2.COLOR_RGB2BGR), [cv2.IMWRITE_JPEG_QUALITY, 95])
        times.append(t)
        size = (img.shape[1], img.shape[0])
        job.step("decode", idx + 1, max(total, idx + 1), "Decoding")
    n = len(times)
    if n == 0:
        raise RuntimeError("no frames in the requested range")
    w, h = size

    def load(i):
        return cv2.cvtColor(cv2.imread(os.path.join(frames_dir, f"{i + 1}.jpg")), cv2.COLOR_BGR2RGB)

    p = int(np.argmin([abs(t - obj["frame"]) for t in times]))
    pts = obj.get("points", [])
    pos = [(pt["x"] * w, pt["y"] * h) for pt in pts if pt.get("include", True)]
    neg = [(pt["x"] * w, pt["y"] * h) for pt in pts if not pt.get("include", True)]
    box = obj.get("rect")
    if box:
        box = [box[0] * w, box[1] * h, (box[0] + box[2]) * w, (box[1] + box[3]) * h]
    if not pos and not box:
        raise RuntimeError("object job needs at least one include click or a box")
    sam = Sam(obj.get("encoder") or "mobile_sam_image_encoder.onnx")
    stride = max(1, int(obj.get("stride") or 1))
    tr = Tracker(sam, w, h)
    done = 0
    modes = {"sam": 0, "flow": 0, "coast": 0, "lost": 0}
    t_start = time.time()

    img = load(p)
    a0 = tr.first(img, pos, neg, box)
    write_png(os.path.join(job.raw_dir, f"{p + 1}.png"), a0)
    g0 = tr.small_gray(img)
    modes["sam"] += 1
    done += 1
    job.step("model", done, n, "Masking", (time.time() - t_start) / done)
    for direction in (1, -1):
        prev_a, prev_g = a0, g0
        clicks = [(x, y, True) for x, y in pos] + [(x, y, False) for x, y in neg]
        i = p + direction
        while 0 <= i < n:
            img = load(i)
            if prev_a is None:
                a, cur, mode = np.zeros((h, w), np.uint8), tr.small_gray(img), "lost"
            else:
                use_sam = abs(i - p) % stride == 0 or i in (0, n - 1)
                a, cur, clicks, mode = tr.next(img, prev_g, prev_a, clicks, use_sam)
            modes[mode] += 1
            write_png(os.path.join(job.raw_dir, f"{i + 1}.png"), a)
            prev_a = None if mode == "lost" else a
            prev_g = cur
            done += 1
            job.step("model", done, n, "Masking", (time.time() - t_start) / done)
            i += direction
    return {
        "times": times,
        "size": size,
        "model": "mobile_sam",
        "model_sec_per_frame": (time.time() - t_start) / max(1, done),
        "encoder_sec_per_frame": sam.t_enc / max(1, sam.n),
        "decoder_sec_per_frame": sam.t_dec / max(1, sam.n),
        "flow_sec_per_frame": tr.t_flow / max(1, n - 1),
        "prompt_frame": p,
        "modes": modes,
        "encoder": sam.encoder,
        "stride": stride,
    }


# ---------------------------------------------------------------------------------------------
# Refinement


def is_identity(r):
    return not (r.get("temporal", 0) > 0 or r.get("smooth", 0) > 0 or r.get("grow", 0) != 0
                or r.get("feather", 0) > 0 or r.get("invert", False)
                or r.get("clip_black", 0.0) > 0 or r.get("clip_white", 1.0) < 1)


def guided_filter(guide, src, radius, eps):
    """He et al. guided filter with a gray guide, both float32 0..1, run on a half-size copy
    (fast guided filter) when the radius allows it."""
    s = 2 if radius >= 4 else 1
    h, w = src.shape
    if s > 1:
        gi = cv2.resize(guide, (w // s, h // s), interpolation=cv2.INTER_AREA)
        pi = cv2.resize(src, (w // s, h // s), interpolation=cv2.INTER_AREA)
    else:
        gi, pi = guide, src
    r = max(1, int(round(radius / s)))

    def box(x):
        return cv2.boxFilter(x, -1, (2 * r + 1, 2 * r + 1), borderType=cv2.BORDER_REFLECT)

    mi, mp = box(gi), box(pi)
    cov = box(gi * pi) - mi * mp
    var = box(gi * gi) - mi * mi
    a = cov / (var + eps)
    b = mp - a * mi
    ma, mb = box(a), box(b)
    if s > 1:
        ma = cv2.resize(ma, (w, h), interpolation=cv2.INTER_LINEAR)
        mb = cv2.resize(mb, (w, h), interpolation=cv2.INTER_LINEAR)
    return np.clip(ma * guide + mb, 0.0, 1.0)


def temporal_filter(window, center, strength):
    """Bilateral in time: neighbours that differ little from this frame (flicker) get averaged,
    ones that differ a lot (real motion) are left out, so edges don't ghost. Frames are uint8;
    the value weight comes from a 256-entry table on the absolute difference."""
    sigma_v = 0.04 + 0.16 * strength
    sigma_t = max(0.75, len(window) / 3.0)
    d = np.arange(256, dtype=np.float32) / 255.0
    value_w = np.exp(-(d * d) / (2 * sigma_v * sigma_v)).astype(np.float32)
    a0 = window[center]
    acc = a0.astype(np.float32)
    wsum = np.ones(a0.shape, np.float32)
    for k, a in enumerate(window):
        if k == center:
            continue
        lut = (value_w * math.exp(-((k - center) ** 2) / (2 * sigma_t ** 2))).reshape(1, 256)
        wv = cv2.LUT(cv2.absdiff(a, a0), lut)
        cv2.accumulateProduct(wv, a.astype(np.float32), acc)
        cv2.accumulate(wv, wsum)
    return acc / (wsum * 255.0)


def refine_frame(a, guide, r, scale):
    """Everything but the temporal pass, on one float32 0..1 matte."""
    if r.get("smooth", 0) > 0 and guide is not None:
        rad = max(1.0, r["smooth"] * scale)
        a = guided_filter(guide, a, rad, 1e-4 + 2e-3 * min(1.0, r["smooth"] / 10.0))
    lo, hi = float(r.get("clip_black", 0.0)), float(r.get("clip_white", 1.0))
    if lo > 0 or hi < 1:
        a = np.clip((a - lo) / max(1e-3, hi - lo), 0.0, 1.0)
    g = r.get("grow", 0) * scale
    if abs(g) >= 0.5:
        k = int(round(abs(g)))
        ker = cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (2 * k + 1, 2 * k + 1))
        a = cv2.dilate(a, ker) if g > 0 else cv2.erode(a, ker)
    f = r.get("feather", 0) * scale
    if f >= 0.5:
        a = cv2.GaussianBlur(a, (0, 0), sigmaX=f / 2.0, borderType=cv2.BORDER_REPLICATE)
    if r.get("invert", False):
        a = 1.0 - a
    return a


def run_refine(job, info, r, out_dir):
    """Refine raw/ into out_dir with params r (see razor_core::MatteRefine)."""
    spec = job.spec
    os.makedirs(out_dir, exist_ok=True)
    for name in os.listdir(out_dir):
        os.remove(os.path.join(out_dir, name))
    n = len(info["times"])
    w, h = info["size"]
    scale = min(w, h) / 1080.0  # refine sizes are pixels on a 1080p frame (short side)
    if is_identity(r):
        for i in range(n):
            os.link(os.path.join(job.raw_dir, f"{i + 1}.png"), os.path.join(out_dir, f"{i + 1}.png"))
        job.step("refine", n, n, "Refining")
        return
    frames_dir = os.path.join(job.dir, "frames")
    guides = None
    if r.get("smooth", 0) > 0:
        if os.path.exists(os.path.join(frames_dir, "1.jpg")):
            guides = (cv2.cvtColor(cv2.imread(os.path.join(frames_dir, f"{i + 1}.jpg")), cv2.COLOR_BGR2GRAY) for i in range(n))
        else:
            guides = (cv2.cvtColor(img, cv2.COLOR_RGB2GRAY) for idx, t, img in decode(spec, job.dir) if idx is not None)
    rad = int(math.ceil(3 * float(r.get("temporal", 0)))) if r.get("temporal", 0) > 0 else 0

    def load(i):
        return cv2.imread(os.path.join(job.raw_dir, f"{i + 1}.png"), cv2.IMREAD_GRAYSCALE)

    cache = {}
    for i in range(n):
        for j in range(max(0, i - rad), min(n, i + rad + 1)):
            if j not in cache:
                cache[j] = load(j)
        for j in [j for j in cache if j < i - rad]:
            del cache[j]
        if rad:
            lo = max(0, i - rad)
            window = [cache[j] for j in range(lo, min(n, i + rad + 1))]
            a = temporal_filter(window, i - lo, float(r["temporal"]))
        else:
            a = cache[i].astype(np.float32) * (1.0 / 255.0)
        guide = None
        if guides is not None:
            g = next(guides)
            if g.shape[:2] != a.shape:
                g = cv2.resize(g, (a.shape[1], a.shape[0]), interpolation=cv2.INTER_AREA)
            guide = g.astype(np.float32) * (1.0 / 255.0)
        a = refine_frame(a, guide, r, scale)
        write_png(os.path.join(out_dir, f"{i + 1}.png"), np.clip(a * 255.0 + 0.5, 0, 255).astype(np.uint8))
        job.step("refine", i + 1, n, "Refining")


def flicker(folder, n):
    """Mean absolute frame-to-frame change of the matte, 0..255. Lower is steadier."""
    prev, tot = None, 0.0
    for i in range(n):
        a = cv2.imread(os.path.join(folder, f"{i + 1}.png"), cv2.IMREAD_GRAYSCALE).astype(np.float32)
        if prev is not None:
            tot += float(np.mean(np.abs(a - prev)))
        prev = a
    return tot / max(1, n - 1)


def write_manifest(job, info, key, r, out_dir):
    spec = job.spec
    w, h = info["size"]
    stats = {k: v for k, v in info.items() if k not in ("times", "size")}
    stats["frames"] = len(info["times"])
    stats["job_seconds"] = round(time.time() - job.t0, 2)
    stats["peak_rss_mb"] = round(peak_rss_mb(), 1)
    m = {
        "format": "razor-matte",
        "version": 1,
        "key": key,
        "kind": spec["kind"],
        "media_path": spec.get("media_path", ""),
        "width": w,
        "height": h,
        "rotation": int(spec.get("rotation", 0)),
        "start": int(round(spec["start"] * FLICKS)),
        "end": int(round(spec["end"] * FLICKS)),
        "rate": {"num": spec["rate"][0], "den": spec["rate"][1]},
        "frame_times": [int(round(t * FLICKS)) for t in info["times"]],
        "files": "{n}.png",
        "refine": r,
        "prompt": spec.get("object"),
        "stats": stats,
    }
    tmp = os.path.join(out_dir, "manifest.json.tmp")
    with open(tmp, "w") as f:
        json.dump(m, f, indent=1)
    os.replace(tmp, os.path.join(out_dir, "manifest.json"))


def cmd_run(folder, out_name="out"):
    """Run the model unless raw/ is already complete (info.json), then refine into out_name/.
    Refine params come from <out_name>.json ({"key": ..., "refine": {...}}) when it exists,
    else from job.json."""
    job = Job(folder)
    job.write_progress(force=True, stage="starting")
    info_path = os.path.join(job.dir, "info.json")
    out_dir = os.path.join(job.dir, out_name)
    rspec_path = os.path.join(job.dir, out_name + ".json")
    if os.path.exists(rspec_path):
        with open(rspec_path) as f:
            rspec = json.load(f)
    else:
        rspec = {"key": job.spec.get("key", ""), "refine": job.spec.get("refine") or {}}
    try:
        if os.path.exists(info_path):
            with open(info_path) as f:
                info = json.load(f)
            info["size"] = tuple(info["size"])
            print(f"raw matte already here ({len(info['times'])} frames), refining only", flush=True)
        else:
            if os.path.isdir(job.raw_dir):
                for name in os.listdir(job.raw_dir):
                    os.remove(os.path.join(job.raw_dir, name))
            info = run_person(job) if job.spec["kind"] == "person" else run_object(job)
            print(f"model done: {len(info['times'])} frames, {info['model_sec_per_frame']:.3f} s/frame", flush=True)
            info["raw_flicker"] = round(flicker(job.raw_dir, len(info["times"])), 4)
            info["model_job_seconds"] = round(time.time() - job.t0, 2)
            with open(info_path + ".tmp", "w") as f:
                json.dump(info, f)
            os.replace(info_path + ".tmp", info_path)
        t1 = time.time()
        r = rspec.get("refine") or {}
        run_refine(job, info, r, out_dir)
        info = dict(info)
        info["refine_seconds"] = round(time.time() - t1, 2)
        info["flicker"] = round(flicker(out_dir, len(info["times"])), 4)
        write_manifest(job, info, rspec.get("key", ""), r, out_dir)
        job.state.update(stage="done", pct=100.0, out=out_name)
        job.write_progress(force=True)
        print(f"done in {fmt_secs(time.time() - job.t0)}, peak {peak_rss_mb():.0f} MB {{\"pct\":100}}", flush=True)
        return 0
    except Cancelled:
        job.state.update(stage="cancelled")
        job.write_progress(force=True)
        print("cancelled", flush=True)
        return 130
    except Exception as e:  # report every failure through progress.json for the app
        import traceback
        traceback.print_exc()
        job.state.update(stage="failed", error=f"{type(e).__name__}: {e}")
        job.write_progress(force=True)
        return 1


# ---------------------------------------------------------------------------------------------
# Benchmark, check pictures and model download


def cmd_bench(video, secs=3.0):
    """Seconds per frame on this machine for each model at 540p and 1080p."""
    c = av.open(video)
    vs = c.streams.video[0]
    frames = []
    for f in c.decode(vs):
        frames.append(f.to_ndarray(format="rgb24"))
        if len(frames) >= max(8, int(secs * 30)):
            break
    c.close()
    res = {}
    which = os.environ.get("RAZOR_SEG_BENCH", "onnx,ncnn-vulkan,ncnn-cpu,sam").split(",")
    for backend in ("onnx", "ncnn-vulkan", "ncnn-cpu"):
        if backend not in which:
            continue
        for label, long in (("540p", 960), ("1080p", 1920)):
            rvm = rvm_backend({"person": {"backend": backend}})
            ts = []
            a = None
            for img in frames[:24]:
                w, h = proc_size(img.shape[1], img.shape[0], long)
                im = cv2.resize(img, (w, h), interpolation=cv2.INTER_AREA)
                t1 = time.time()
                a = rvm(im)
                ts.append(time.time() - t1)
            res[f"{backend} {label}"] = round(float(np.median(ts[4:])), 4)
            cv2.imwrite(f"/tmp/rvm-bench-{backend}-{label}.png", np.clip(a * 255, 0, 255).astype(np.uint8))
            print(rvm.name, label, res[f"{backend} {label}"], "s/frame", flush=True)
    if "sam" not in which:
        print(json.dumps(res), flush=True)
        return
    for enc in ("mobile_sam_image_encoder.onnx", "q/mobile_sam.encoder.quant.onnx"):
        if not os.path.exists(os.path.join(MODELS, enc)):
            continue
        sam = Sam(enc)
        for label, long in (("540p", 960), ("1080p", 1920)):
            img = frames[0]
            w, h = proc_size(img.shape[1], img.shape[0], long)
            im = cv2.resize(img, (w, h), interpolation=cv2.INTER_AREA)
            sam.t_enc = sam.t_dec = 0.0
            sam.n = 0
            tr = Tracker(sam, w, h)
            for _ in range(4):
                sam.segment(im, [(w / 2, h / 2)], [])
            g = tr.small_gray(im)
            t1 = time.time()
            for _ in range(5):
                tr.dis.calc(g, g, None)
            flow = (time.time() - t1) / 5
            res[f"{enc} {label}"] = {"encoder": round(sam.t_enc / 4, 4), "decoder": round(sam.t_dec / 4, 4), "flow": round(flow, 4)}
            print(enc, label, res[f"{enc} {label}"], flush=True)
    print(json.dumps(res), flush=True)
    print(f"peak rss {peak_rss_mb():.0f} MB", flush=True)


def cmd_overlay(folder, out_name, picks, dest):
    """Check pictures: for each picked frame (1-based), the source frame with the matte tinted
    green over it and the background dimmed, next to the matte itself. Writes PNGs to `dest`."""
    job = Job(folder)
    mdir = os.path.join(job.dir, out_name)
    with open(os.path.join(mdir, "manifest.json")) as f:
        m = json.load(f)
    want = set(picks)
    os.makedirs(dest, exist_ok=True)
    for idx, t, img in decode(job.spec, job.dir):
        n = idx + 1
        if n not in want:
            continue
        a = cv2.imread(os.path.join(mdir, f"{n}.png"), cv2.IMREAD_GRAYSCALE)
        if a.shape != img.shape[:2]:
            a = cv2.resize(a, (img.shape[1], img.shape[0]), interpolation=cv2.INTER_LINEAR)
        k = a.astype(np.float32)[..., None] / 255.0
        tint = np.array([40, 255, 90], np.float32)
        over = img.astype(np.float32) * (0.25 + 0.75 * k) * (1 - 0.35 * k) + tint * 0.35 * k
        side = np.concatenate([over, np.repeat(a[..., None], 3, axis=2).astype(np.float32)], axis=1)
        side = np.clip(side, 0, 255).astype(np.uint8)
        long = max(side.shape[:2])
        if long > 1600:
            s = 1600 / long
            side = cv2.resize(side, (int(side.shape[1] * s), int(side.shape[0] * s)), interpolation=cv2.INTER_AREA)
        cv2.imwrite(os.path.join(dest, f"Frame {n}.png"), cv2.cvtColor(side, cv2.COLOR_RGB2BGR))
        if n >= max(want):
            break
    print("overlays in", dest, "frames", len(m["frame_times"]), flush=True)


def cmd_score(folder, out_name, gt_video):
    """IoU of a finished matte against a ground-truth mask video with the same frames (the
    make_test_clip.sh mask). Prints mean, worst, and the share of frames under 0.9."""
    mdir = os.path.join(folder, out_name)
    with open(os.path.join(mdir, "manifest.json")) as f:
        m = json.load(f)
    n = len(m["frame_times"])
    c = av.open(gt_video)
    ious = []
    for i, fr in enumerate(c.decode(c.streams.video[0])):
        if i >= n:
            break
        gt = fr.to_ndarray(format="gray") > 127
        a = cv2.imread(os.path.join(mdir, f"{i + 1}.png"), cv2.IMREAD_GRAYSCALE)
        if a.shape != gt.shape:
            a = cv2.resize(a, (gt.shape[1], gt.shape[0]), interpolation=cv2.INTER_LINEAR)
        ious.append(iou(a > 127, gt))
    c.close()
    ious = np.array(ious)
    worst = int(np.argmin(ious))
    r = {"frames": len(ious), "mean_iou": round(float(ious.mean()), 4), "min_iou": round(float(ious.min()), 4),
         "worst_frame": worst + 1, "under_0.9": round(float((ious < 0.9).mean()), 4)}
    print(json.dumps(r), flush=True)


def cmd_fetch_models(ncnn=False):
    import urllib.request
    os.makedirs(os.path.join(MODELS, "ncnn"), exist_ok=True)
    for name, url in list(MODEL_URLS.items()) + (list(NCNN_URLS.items()) if ncnn else []):
        path = os.path.join(MODELS, name)
        if os.path.exists(path) and os.path.getsize(path) > 0:
            continue
        print("downloading", name, flush=True)
        urllib.request.urlretrieve(url, path + ".part")
        os.replace(path + ".part", path)
    print("models ready", flush=True)


def main(argv):
    if len(argv) >= 2 and argv[0] in ("run", "refine"):
        return cmd_run(argv[1], argv[2] if len(argv) > 2 else "out")
    if len(argv) >= 2 and argv[0] == "bench":
        cmd_bench(argv[1], float(argv[2]) if len(argv) > 2 else 3.0)
        return 0
    if len(argv) >= 5 and argv[0] == "overlay":
        cmd_overlay(argv[1], argv[2], [int(x) for x in argv[4:]], argv[3])
        return 0
    if len(argv) >= 4 and argv[0] == "score":
        cmd_score(argv[1], argv[2], argv[3])
        return 0
    if argv and argv[0] == "fetch-models":
        cmd_fetch_models(ncnn="--ncnn" in argv)
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
