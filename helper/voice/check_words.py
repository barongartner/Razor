#!/usr/bin/env python3
"""Transcribe Speech Generator output back with faster-whisper, to check it says what it was
asked to and that Kokoro's word timings line up with what a recogniser hears. Used by the
razor-voice helper tests; runs in ~/cb (faster-whisper 1.2.1, base.en in ~/hf-cache).

    ~/cb/bin/python check_words.py <wav>...

Prints one JSON object per file: {"file": ..., "words": [{"start", "end", "text"}], "secs": ...}
"""
import glob
import json
import os
import sys
import time


def find_model(name):
    home = os.path.expanduser("~")
    for root in (os.path.join(home, "hf-cache"), os.path.join(home, "hf-cache", "hub")):
        hits = glob.glob(os.path.join(root, "models--Systran--faster-whisper-%s" % name, "snapshots", "*", "model.bin"))
        if hits:
            return os.path.dirname(sorted(hits)[-1])
    return name


def main(paths):
    os.environ.setdefault("HF_HUB_OFFLINE", "1")
    from faster_whisper import WhisperModel

    model = WhisperModel(find_model("base.en"), device="cpu", compute_type="int8", cpu_threads=4)
    for p in paths:
        t0 = time.time()
        segs, _ = model.transcribe(p, language="en", beam_size=5, word_timestamps=True, vad_filter=False)
        words = [{"start": round(w.start, 3), "end": round(w.end, 3), "text": w.word.strip()} for s in segs for w in (s.words or [])]
        print(json.dumps({"file": os.path.basename(p), "words": words, "secs": round(time.time() - t0, 2)}), flush=True)


if __name__ == "__main__":
    main(sys.argv[1:])
