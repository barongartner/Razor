#!/usr/bin/env python3
"""Razor transcript job, runs on the render helper inside ~/cb (faster-whisper 1.2.1).

    ~/cb/bin/python transcribe.py <audio> <out.json> [--model base.en|small.en] [--offset S]

Writes razor_analysis::formats::Transcript JSON (seconds, word timestamps) and prints
"PROGRESS <0..1>" lines so Razor can show progress. Models load from the local Hugging Face
cache only (no network). razor-analysis uploads this file to ~/razor/analysis/bin and runs it;
edit it here, not on the helper.
"""
import argparse
import glob
import json
import os
import sys
import time

# The helper's i5-3550 has AVX but no AVX2 or AVX-512. The Intel MKL bundled in ~/cb has been
# seen running AVX-512 kernels there and dying with SIGILL (found by razor-enhance with torch;
# CTranslate2 links MKL too). Pin MKL's code path and CTranslate2's ISA dispatch to AVX before
# anything loads them. Razor's run.sh also retries a run that dies by a signal.
os.environ.setdefault("MKL_ENABLE_INSTRUCTIONS", "AVX")
os.environ.setdefault("MKL_CBWR", "AVX")
os.environ.setdefault("CT2_FORCE_CPU_ISA", "AVX")


def find_model(name):
    home = os.path.expanduser("~")
    for root in (os.path.join(home, "hf-cache"), os.path.join(home, "hf-cache", "hub")):
        hits = glob.glob(os.path.join(root, "models--Systran--faster-whisper-%s" % name, "snapshots", "*", "model.bin"))
        if hits:
            return os.path.dirname(sorted(hits)[-1])
    return name  # let faster-whisper try (needs network)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("audio")
    ap.add_argument("out")
    ap.add_argument("--model", default="small.en")
    ap.add_argument("--offset", type=float, default=0.0, help="seconds added to every time")
    ap.add_argument("--threads", type=int, default=4)
    ap.add_argument("--beam", type=int, default=5)
    args = ap.parse_args()

    os.environ.setdefault("HF_HUB_OFFLINE", "1")
    from faster_whisper import WhisperModel

    t0 = time.time()
    model = WhisperModel(find_model(args.model), device="cpu", compute_type="int8", cpu_threads=args.threads)
    load_s = time.time() - t0
    print("RAZOR_INFO model %s loaded in %.1fs" % (args.model, load_s), flush=True)

    t1 = time.time()
    segments, info = model.transcribe(
        args.audio,
        beam_size=args.beam,
        word_timestamps=True,
        vad_filter=True,
        vad_parameters={"min_silence_duration_ms": 500},
        condition_on_previous_text=False,
    )
    duration = float(info.duration or 0.0)
    off = args.offset
    out_segments = []
    for s in segments:
        words = []
        for w in s.words or []:
            words.append({
                "start": round(w.start + off, 3),
                "end": round(w.end + off, 3),
                "text": w.word.strip(),
                "prob": round(float(w.probability), 3),
            })
        out_segments.append({
            "start": round(s.start + off, 3),
            "end": round(s.end + off, 3),
            "text": s.text.strip(),
            "no_speech_prob": round(float(s.no_speech_prob), 3),
            "avg_logprob": round(float(s.avg_logprob), 3),
            "words": words,
        })
        if duration > 0:
            print("PROGRESS %.4f" % min(1.0, s.end / duration), flush=True)
    elapsed = time.time() - t1
    result = {
        "version": 1,
        "model": args.model,
        "language": info.language,
        "language_prob": round(float(info.language_probability), 3),
        "duration": round(duration, 3),
        "segments": out_segments,
        "elapsed": round(elapsed, 2),
    }
    tmp = args.out + ".tmp"
    with open(tmp, "w") as f:
        json.dump(result, f)
    os.replace(tmp, args.out)
    rss = 0
    try:
        with open("/proc/self/status") as f:
            for line in f:
                if line.startswith("VmHWM:"):
                    rss = int(line.split()[1]) // 1024
    except OSError:
        pass
    print("RAZOR_INFO transcribed %.1fs of audio in %.1fs (%.1fx realtime), peak RSS %d MB" % (duration, elapsed, duration / max(elapsed, 1e-6), rss), flush=True)
    print("PROGRESS 1", flush=True)


if __name__ == "__main__":
    sys.exit(main())
