#!/usr/bin/env python3
# Razor AI audio tools. Runs on the render helper; crates/razor-enhance drives it over ssh.
#
#   razor_enhance.py enhance  IN.wav OUT.wav [--atten-lim 100] [--pf]
#   razor_enhance.py separate IN.wav OUTDIR [--model hybrid|htdemucs|mrx] [--keep-raw]
#   razor_enhance.py tag      IN.wav OUT.json [IN.wav OUT.json ...] [--window 2.0] [--hop 1.0]
#   razor_enhance.py info
#
# Contract with the Rust side:
# - Input WAVs are 48 kHz float32 (other rates get resampled), any channel count.
# - Every output WAV is 48 kHz float32 with exactly the input's length and channel count, and is
#   sample-aligned with it: output sample k is the processed version of input sample k.
# - separate writes dialogue.wav, music.wav and other.wav into OUTDIR, and
#   dialogue + music + other == input (other is the residual), so the three stems always sum
#   back to the original.
# - Progress lines on stdout: "PROGRESS <0..1> <message>". The last stdout line is
#   "RESULT <json>". Errors go to stderr with a non-zero exit.
#
# Everything lives under $RAZOR_ENHANCE_HOME (default ~/razor/enhance); install.sh sets it up.

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time

# The helper's i5-3550 has AVX but no AVX2 or AVX-512, yet torch 2.6's bundled MKL sometimes
# runs its AVX-512 log10 kernel (mkl_vml_kernel_sLog10_Z0HAynn) and dies with SIGILL: 4 of 30
# and 3 of 30 CNN14 runs crashed, even with MKL_ENABLE_INSTRUCTIONS=AVX. It looks like MKL's
# lazy per-function dispatch racing when OpenMP threads make the first call at once, so
# `threads()` makes the first call of each vector math function on one thread, and MKL's
# reproducible-results switch pins its code path to AVX. With both: 0 of 60 runs crashed.
# Set before torch loads.
os.environ.setdefault("MKL_ENABLE_INSTRUCTIONS", "AVX")
os.environ.setdefault("MKL_CBWR", "AVX")

ROOT = os.environ.get("RAZOR_ENHANCE_HOME", os.path.expanduser("~/razor/enhance"))
sys.path.insert(0, os.path.join(ROOT, "pylib"))
sys.path.insert(1, os.path.join(ROOT, "mrx-src"))

import numpy as np  # noqa: E402
import soundfile as sf  # noqa: E402

SR = 48000
VERSION = "razor-enhance-helper 1"
DF_BIN = os.path.join(ROOT, "bin", "deep-filter")
MODELS = os.path.join(ROOT, "models")
DEMUCS_SIG = "955717e8"  # htdemucs (4 sources, 44.1 kHz)


def progress(frac, msg=""):
    print(f"PROGRESS {max(0.0, min(1.0, frac)):.4f} {msg}", flush=True)


def result(obj):
    import resource

    # Peak resident memory of this process and of finished children (deep-filter), in MB.
    obj["peak_rss_mb"] = round(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1024, 1)
    obj["peak_child_rss_mb"] = round(resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss / 1024, 1)
    print("RESULT " + json.dumps(obj), flush=True)


def wait_for_memory(need_mb, timeout=600):
    """The helper has 4 GB shared with other jobs that don't all take the lock. Wait until
    `need_mb` is available (MemAvailable), up to `timeout` seconds, then give up loudly
    rather than get OOM-killed halfway."""
    t0 = time.time()
    while True:
        avail = 0
        with open("/proc/meminfo") as f:
            for line in f:
                if line.startswith("MemAvailable:"):
                    avail = int(line.split()[1]) // 1024
        if avail >= need_mb:
            return avail
        if time.time() - t0 > timeout:
            raise SystemExit(f"helper short on memory: {avail} MB free, need {need_mb} MB")
        progress(0.0, f"waiting for helper memory ({avail} of {need_mb} MB free)")
        time.sleep(5)


def read_wav(path):
    x, sr = sf.read(path, dtype="float32", always_2d=True)
    return x, sr


def write_wav(path, x, sr=SR):
    tmp = path + ".part"
    sf.write(tmp, np.ascontiguousarray(x, dtype=np.float32), sr, subtype="FLOAT", format="WAV")
    os.replace(tmp, path)


def resample(x, sr_in, sr_out):
    """x is (n, ch). Polyphase resample, zero phase (no delay)."""
    if sr_in == sr_out:
        return x
    from math import gcd
    from scipy.signal import resample_poly

    g = gcd(sr_in, sr_out)
    return resample_poly(x, sr_out // g, sr_in // g, axis=0).astype(np.float32)


def fit_len(x, n):
    """Trim or zero-pad (n_x, ch) to exactly n rows."""
    if len(x) >= n:
        return x[:n]
    return np.concatenate([x, np.zeros((n - len(x), x.shape[1]), dtype=x.dtype)])


def load_input(path):
    x, sr = read_wav(path)
    if sr != SR:
        x = resample(x, sr, SR)
    return x


_warm = False


def threads():
    """torch, warmed up (see the MKL note at the top) and set to use every core."""
    global _warm
    import torch

    if not _warm:
        torch.set_num_threads(1)
        with torch.no_grad():
            v = torch.rand(1 << 16) + 0.5
            for f in (torch.log10, torch.log, torch.log1p, torch.exp, torch.expm1, torch.sqrt, torch.tanh, torch.sigmoid, torch.sin, torch.cos, torch.abs, torch.erf):
                f(v)
        _warm = True
    torch.set_num_threads(max(1, os.cpu_count() or 1))
    return torch


# ----------------------------------------------------------------------------------------------
# Enhance speech: DeepFilterNet 3 (Rust binary, tract inference, 48 kHz full band).


def deep_filter(x, atten_lim=100.0, pf=False):
    """x (n, ch) at 48 kHz -> enhanced (n, ch), sample-aligned."""
    n = len(x)
    if n == 0:
        return x.copy()
    peak = float(np.abs(x).max())
    if peak < 1e-7:
        return np.zeros_like(x)
    g = 0.9 / peak
    pad = np.zeros((SR // 2, x.shape[1]), dtype=np.float32)
    with tempfile.TemporaryDirectory(dir=os.environ.get("RAZOR_TMP")) as td:
        src = os.path.join(td, "in.wav")
        sf.write(src, np.concatenate([x * g, pad]), SR, subtype="FLOAT")
        out_dir = os.path.join(td, "out")
        cmd = [DF_BIN, "-D", "-a", str(float(atten_lim)), "-o", out_dir, src]
        if pf:
            cmd.insert(1, "--pf")
        r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if r.returncode != 0:
            raise RuntimeError("deep-filter failed: " + r.stderr[-800:])
        y, sr = read_wav(os.path.join(out_dir, "in.wav"))
    if sr != SR:
        raise RuntimeError(f"deep-filter wrote {sr} Hz")
    return fit_len(y, n) / g


def audio_mb(x):
    return x.size * 4 / 1e6


def cmd_enhance(a):
    x = load_input(a.inp)
    # Measured: about 110 MB plus 3 copies of the audio.
    wait_for_memory(int(200 + 4 * audio_mb(x)))
    dur = len(x) / SR
    progress(0.02, "deepfilternet")
    t0 = time.time()
    # deep-filter keeps the whole file in RAM (about 4 bytes per sample in and out, plus the
    # STFT state), so feed it 5 minute pieces with 1 s of context on both sides.
    piece, ctx = 300 * SR, SR
    out = np.zeros_like(x)
    starts = list(range(0, max(1, len(x)), piece))
    for i, s in enumerate(starts):
        e = min(len(x), s + piece)
        a0, b0 = max(0, s - ctx), min(len(x), e + ctx)
        y = deep_filter(x[a0:b0], a.atten_lim, a.pf)
        out[s:e] = y[s - a0 : s - a0 + (e - s)]
        progress(0.02 + 0.96 * (i + 1) / len(starts), "deepfilternet")
    secs = time.time() - t0
    write_wav(a.out, out)
    result({"seconds": secs, "duration": dur, "rtf": secs / max(dur, 1e-9), "model": "deepfilternet3", "atten_lim": a.atten_lim, "pf": a.pf})


# ----------------------------------------------------------------------------------------------
# Separation.

_demucs = None
_mrx = None


def demucs_model():
    global _demucs
    if _demucs is None:
        torch = threads()
        from demucs.states import load_model

        # The htdemucs checkpoint pickles its model class, so it can't load weights_only.
        # install.sh checks its sha256 (the "8726e21a" suffix is its prefix) before use.
        path = os.path.join(MODELS, "demucs", DEMUCS_SIG + "-8726e21a.th")
        m = load_model(torch.load(path, map_location="cpu", weights_only=False))
        m.eval()
        _demucs = m
    return _demucs


def mrx_model():
    global _mrx
    if _mrx is None:
        torch = threads()
        from mrx import MRX

        m = MRX().eval()
        m.load_state_dict(torch.load(os.path.join(MODELS, "mrx_default.pth"), map_location="cpu", weights_only=True))
        _mrx = m
    return _mrx


def chunked(n, core, ctx):
    """Yield (core_start, core_end, ctx_start, ctx_end) over n samples."""
    s = 0
    while s < n:
        e = min(n, s + core)
        yield s, e, max(0, s - ctx), min(n, e + ctx)
        s = e


def run_demucs(x, prog=None):
    """x (n, ch) at 48 kHz -> dict of drums/bass/other/vocals, each (n, ch) at 48 kHz."""
    torch = threads()
    import julius
    from demucs.apply import apply_model

    model = demucs_model()
    n, ch = x.shape
    t = torch.from_numpy(np.ascontiguousarray(x.T))
    if ch == 1:
        t = t.repeat(2, 1)
    elif ch > 2:
        t = t[:2]
    t = julius.resample_frac(t, 480, 441)  # 48k -> 44.1k
    N = t.shape[-1]
    out = torch.zeros(len(model.sources), 2, N)
    chunks = list(chunked(N, 30 * 44100, 3 * 44100))
    with torch.no_grad():
        for i, (s, e, a0, b0) in enumerate(chunks):
            seg = t[:, a0:b0]
            ref = seg.mean(0)
            mu, sd = ref.mean(), ref.std().clamp_min(1e-8)
            y = apply_model(model, ((seg - mu) / sd)[None], shifts=0, split=True, overlap=0.25, progress=False, device="cpu")[0]
            y = y * sd + mu / len(model.sources)
            out[:, :, s:e] = y[:, :, s - a0 : s - a0 + (e - s)]
            if prog:
                prog((i + 1) / len(chunks))
    res = {}
    for k, name in enumerate(model.sources):
        y = julius.resample_frac(out[k], 441, 480).numpy().T  # (n48, 2)
        y = fit_len(y, n)
        if ch == 1:
            y = y.mean(1, keepdims=True)
        elif ch > 2:
            y = np.concatenate([y, np.zeros((n, ch - 2), dtype=np.float32)], 1)
        res[name] = y.astype(np.float32)
    return res


def lufs(x, sr):
    import pyloudnorm

    try:
        v = pyloudnorm.Meter(sr).integrated_loudness(x)
    except Exception:
        return None
    return v if np.isfinite(v) else None


def run_mrx(x, prog=None):
    """x (n, ch) at 48 kHz -> dict of music/speech/sfx, each (n, ch) at 48 kHz."""
    torch = threads()
    import julius

    model = mrx_model()
    n, ch = x.shape
    t = torch.from_numpy(np.ascontiguousarray(x.T))
    t = julius.resample_frac(t, 480, 441)
    N = t.shape[-1]
    lv = lufs(t.numpy().T, 44100)
    gain = 10 ** ((-27.0 - lv) / 20) if lv is not None else 1.0
    out = torch.zeros(3, t.shape[0], N)
    # The BLSTM sees the whole chunk, so RAM grows with chunk length: 20 s chunks, 2 s context.
    chunks = list(chunked(N, 20 * 44100, 2 * 44100))
    with torch.no_grad():
        for i, (s, e, a0, b0) in enumerate(chunks):
            y = model(t[:, a0:b0] * gain) / gain
            out[:, :, s:e] = y[:, :, s - a0 : s - a0 + (e - s)]
            if prog:
                prog((i + 1) / len(chunks))
    res = {}
    for k, name in enumerate(["music", "speech", "sfx"]):
        res[name] = fit_len(julius.resample_frac(out[k], 441, 480).numpy().T, n).astype(np.float32)
    return res


def cmd_separate(a):
    x = load_input(a.inp)
    # Measured peaks on 60 s mono: mrx 1281 MB, hybrid 1588 MB; stems and resampled copies add
    # about 12 copies of the audio on top.
    base = {"mrx": 1300, "htdemucs": 1450, "hybrid": 1650}.get(a.model, 1650)
    wait_for_memory(int(base + 12 * audio_mb(x)))
    n = len(x)
    dur = n / SR
    os.makedirs(a.outdir, exist_ok=True)
    t0 = time.time()
    raw = {}
    model = a.model
    if model == "htdemucs":
        d = run_demucs(x, lambda f: progress(0.05 + 0.85 * f, "htdemucs"))
        raw.update({"demucs_" + k: v for k, v in d.items()})
        dialogue = d["vocals"]
        music = d["drums"] + d["bass"] + d["other"]
    elif model == "mrx":
        m = run_mrx(x, lambda f: progress(0.05 + 0.85 * f, "mrx"))
        raw.update({"mrx_" + k: v for k, v in m.items()})
        dialogue = m["speech"]
        music = m["music"]
    elif model == "hybrid":
        # Dialogue: htdemucs vocals cleaned by DeepFilterNet (demucs leaves noise and room tone
        # in the vocal stem; DeepFilterNet strips it). Music: MRX's music stem (trained on
        # speech/music/effects soundtracks, so noise and effects stay out of it). Other: the
        # rest, which keeps the three stems summing back to the mix.
        d = run_demucs(x, lambda f: progress(0.03 + 0.55 * f, "htdemucs"))
        raw.update({"demucs_" + k: v for k, v in d.items()})
        progress(0.6, "deepfilternet")
        dialogue = deep_filter(d["vocals"], a.atten_lim)
        del d
        m = run_mrx(x, lambda f: progress(0.62 + 0.33 * f, "mrx"))
        raw.update({"mrx_" + k: v for k, v in m.items()})
        music = m["music"]
    else:
        raise SystemExit(f"unknown model {model}")
    other = x - dialogue - music
    secs = time.time() - t0
    write_wav(os.path.join(a.outdir, "dialogue.wav"), dialogue)
    write_wav(os.path.join(a.outdir, "music.wav"), music)
    write_wav(os.path.join(a.outdir, "other.wav"), other)
    if a.keep_raw:
        for k, v in raw.items():
            write_wav(os.path.join(a.outdir, k + ".wav"), v)
    result({"seconds": secs, "duration": dur, "rtf": secs / max(dur, 1e-9), "model": model, "stems": ["dialogue", "music", "other"]})


# ----------------------------------------------------------------------------------------------
# Tagging: PANNs CNN14 (AudioSet, 527 classes) folded into dialogue / music / sfx / ambience.

ROLES = ["dialogue", "music", "sfx", "ambience"]

DIALOGUE_NAMES = {
    "Shout", "Yell", "Whispering", "Children shouting", "Battle cry", "Narration, monologue",
    "Conversation", "Speech synthesizer", "Babbling",
}
MUSIC_NAMES = {
    "Singing", "Choir", "Chant", "Mantra", "Rapping", "Humming", "Yodeling", "Male singing",
    "Female singing", "Child singing", "Synthetic singing", "Beatboxing",
}
AMBIENCE_NAMES = {
    "Wind", "Rustling leaves", "Wind noise (microphone)", "Rain", "Raindrop", "Rain on surface",
    "Stream", "Waterfall", "Ocean", "Waves, surf", "Thunderstorm", "Thunder", "Water", "Crowd",
    "Hubbub, speech noise, speech babble", "Chatter", "Traffic noise, roadway noise",
    "Air conditioning", "Mechanical fan", "Hum", "Mains hum", "Noise", "Environmental noise",
    "Background noise", "Static", "White noise", "Pink noise", "Inside, small room",
    "Inside, large room or hall", "Inside, public space", "Outside, urban or manmade",
    "Outside, rural or natural", "Rumble", "Bird", "Bird vocalization, bird call, bird song",
    "Chirp, tweet", "Insect", "Cricket", "Frog", "Field recording", "Reverberation", "Echo",
    "Throbbing", "Vibration", "Cacophony", "Buzz", "Fire", "Crackle", "Distortion",
}
IGNORE_NAMES = {"Silence"}
SUBTREE_ROLES = {
    "/m/09x0r": "dialogue",  # Speech
    "/m/04rlf": "music",  # Music
    "/t/dd00123": "ambience",  # Channel, environment and background
}


def role_table():
    import csv

    labels = []
    with open(os.path.join(MODELS, "class_labels_indices.csv"), newline="") as f:
        for row in csv.DictReader(f):
            labels.append((row["mid"], row["display_name"]))
    onto = json.load(open(os.path.join(MODELS, "ontology.json")))
    children = {o["id"]: o.get("child_ids", []) for o in onto}
    sub = {}
    for root, role in SUBTREE_ROLES.items():
        stack = [root]
        while stack:
            k = stack.pop()
            if k in sub:
                continue
            sub[k] = role
            stack.extend(children.get(k, []))
    roles = []
    for mid, name in labels:
        if name in IGNORE_NAMES:
            roles.append(None)
        elif name in DIALOGUE_NAMES:
            roles.append("dialogue")
        elif name in MUSIC_NAMES:
            roles.append("music")
        elif name in AMBIENCE_NAMES:
            roles.append("ambience")
        else:
            roles.append(sub.get(mid, "sfx"))
    return labels, roles


def cnn14():
    torch = threads()
    import torch.nn as nn
    import torch.nn.functional as F
    from torchlibrosa.stft import LogmelFilterBank, Spectrogram

    class ConvBlock(nn.Module):
        def __init__(self, i, o):
            super().__init__()
            self.conv1 = nn.Conv2d(i, o, 3, 1, 1, bias=False)
            self.conv2 = nn.Conv2d(o, o, 3, 1, 1, bias=False)
            self.bn1 = nn.BatchNorm2d(o)
            self.bn2 = nn.BatchNorm2d(o)

        def forward(self, x, pool=(2, 2)):
            x = F.relu_(self.bn1(self.conv1(x)))
            x = F.relu_(self.bn2(self.conv2(x)))
            return F.avg_pool2d(x, kernel_size=pool)

    class Cnn14(nn.Module):
        # PANNs CNN14 (Kong et al. 2020, MIT), inference only.
        def __init__(self):
            super().__init__()
            self.spectrogram_extractor = Spectrogram(n_fft=1024, hop_length=320, win_length=1024, window="hann", center=True, pad_mode="reflect", freeze_parameters=True)
            self.logmel_extractor = LogmelFilterBank(sr=32000, n_fft=1024, n_mels=64, fmin=50, fmax=14000, ref=1.0, amin=1e-10, top_db=None, freeze_parameters=True)
            self.bn0 = nn.BatchNorm2d(64)
            chans = [1, 64, 128, 256, 512, 1024, 2048]
            for k in range(6):
                setattr(self, f"conv_block{k + 1}", ConvBlock(chans[k], chans[k + 1]))
            self.fc1 = nn.Linear(2048, 2048)
            self.fc_audioset = nn.Linear(2048, 527)

        def forward(self, wav):
            x = self.logmel_extractor(self.spectrogram_extractor(wav))
            x = self.bn0(x.transpose(1, 3)).transpose(1, 3)
            for k in range(6):
                x = getattr(self, f"conv_block{k + 1}")(x, (2, 2) if k < 5 else (1, 1))
            x = torch.mean(x, dim=3)
            x = torch.max(x, dim=2)[0] + torch.mean(x, dim=2)
            x = F.relu_(self.fc1(x))
            return torch.sigmoid(self.fc_audioset(x))

    m = Cnn14()
    ck = torch.load(os.path.join(MODELS, "Cnn14_mAP0431.pth"), map_location="cpu", weights_only=False)
    m.load_state_dict(ck["model"], strict=False)
    return m.eval()


def tag_one(model, torch, x, window, hop, labels, role_idx, prog):
    """CNN14 over 2 s windows (1 s hop) of x (n, ch) at 48 kHz -> list of window dicts."""
    x32 = resample(x.mean(1)[:, None], SR, 32000)[:, 0]
    win, hop = int(window * 32000), int(hop * 32000)
    starts = list(range(0, max(1, len(x32) - win) + 1, hop)) if len(x32) > win else [0]
    if len(x32) > win and starts[-1] + win < len(x32):
        starts.append(len(x32) - win)
    windows = []
    batch = 8
    with torch.no_grad():
        for b in range(0, len(starts), batch):
            ss = starts[b : b + batch]
            segs = np.stack([np.pad(x32[s : s + win], (0, max(0, win - len(x32[s : s + win])))) for s in ss])
            probs = model(torch.from_numpy(segs.astype(np.float32))).numpy()
            for s, p in zip(ss, probs):
                seg = x32[s : s + win]
                level = 20 * np.log10(max(1e-9, float(np.sqrt(np.mean(seg**2))) if len(seg) else 1e-9))
                scores = {r: float(p[role_idx[r]].max()) if role_idx[r] else 0.0 for r in ROLES}
                top = np.argsort(-p)[:5]
                windows.append(
                    {
                        "start": s / 32000,
                        "end": min(len(x32), s + win) / 32000,
                        "level_db": level,
                        "scores": scores,
                        "top": [[labels[i][1], float(p[i])] for i in top],
                    }
                )
            prog(min(1.0, (b + batch) / len(starts)))
    return windows


def cmd_tag(a):
    """tag IN OUT [IN OUT ...]: one model load for any number of files."""
    if len(a.pairs) % 2:
        raise SystemExit("tag takes IN.wav OUT.json pairs")
    pairs = list(zip(a.pairs[0::2], a.pairs[1::2]))
    torch = threads()
    # Measured peak 1045 MB on 30 s (model 330 MB, activations for a batch of 8 windows).
    biggest = max(os.path.getsize(i) for i, _ in pairs) / 1e6
    wait_for_memory(int(1100 + 3 * biggest))
    labels, roles = role_table()
    role_idx = {r: [i for i, rr in enumerate(roles) if rr == r] for r in ROLES}
    t0 = time.time()
    model = cnn14()
    progress(0.05, "cnn14 loaded")
    total = 0.0
    nwin = 0
    for k, (inp, outp) in enumerate(pairs):
        x = load_input(inp)
        dur = len(x) / SR
        total += dur
        base, span = 0.05 + 0.95 * k / len(pairs), 0.95 / len(pairs)
        windows = tag_one(model, torch, x, a.window, a.hop, labels, role_idx, lambda f: progress(base + span * f, "cnn14"))
        nwin += len(windows)
        out = {"model": "panns_cnn14", "duration": dur, "window": a.window, "hop": a.hop, "windows": windows}
        tmp = outp + ".part"
        with open(tmp, "w") as f:
            json.dump(out, f)
        os.replace(tmp, outp)
    secs = time.time() - t0
    result({"seconds": secs, "duration": total, "rtf": secs / max(total, 1e-9), "model": "panns_cnn14", "files": len(pairs), "windows": nwin})


def cmd_info(a):
    have = {
        "deep_filter": os.path.exists(DF_BIN),
        "htdemucs": os.path.isdir(os.path.join(MODELS, "demucs")),
        "mrx": os.path.exists(os.path.join(MODELS, "mrx_default.pth")),
        "cnn14": os.path.exists(os.path.join(MODELS, "Cnn14_mAP0431.pth")),
    }
    result({"version": VERSION, "root": ROOT, "models": have})


def main():
    p = argparse.ArgumentParser(description="Razor AI audio tools (render helper side)")
    sub = p.add_subparsers(dest="cmd", required=True)
    e = sub.add_parser("enhance")
    e.add_argument("inp")
    e.add_argument("out")
    e.add_argument("--atten-lim", type=float, default=100.0)
    e.add_argument("--pf", action="store_true")
    s = sub.add_parser("separate")
    s.add_argument("inp")
    s.add_argument("outdir")
    s.add_argument("--model", default="hybrid", choices=["hybrid", "htdemucs", "mrx"])
    s.add_argument("--atten-lim", type=float, default=100.0)
    s.add_argument("--keep-raw", action="store_true")
    t = sub.add_parser("tag")
    t.add_argument("pairs", nargs="+", help="IN.wav OUT.json, repeated")
    t.add_argument("--window", type=float, default=2.0)
    t.add_argument("--hop", type=float, default=1.0)
    sub.add_parser("info")
    a = p.parse_args()
    {"enhance": cmd_enhance, "separate": cmd_separate, "tag": cmd_tag, "info": cmd_info}[a.cmd](a)


if __name__ == "__main__":
    main()
