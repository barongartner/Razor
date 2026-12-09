#!/usr/bin/env python3
"""Razor's Speech Generator, run on the render helper: Kokoro-82M text to speech.

The Rust side (crates/razor-voice) plans the job: it parses the script's markers, splits it into
sentence chunks and pauses, and uploads this file plus a plan JSON. This script only speaks the
chunks, stitches them, and finishes the audio with ffmpeg.

    razor_tts.py synth <plan.json> <out dir>     -> <out dir>/voice.wav + voice.json
    razor_tts.py previews <out dir> <voice>[=Name]...  -> <out dir>/<voice>.wav, one model load
    razor_tts.py check                           -> versions, exits 0 when everything loads

The model runs in ONNX Runtime (models/kokoro.onnx, exported from the official weights by
setup.sh with its duration output kept). On the helper's i5-3550 that speaks at 0.65x realtime
against torch's 0.80, loads in about 3 s against 12, and peaks at 0.8 GB against 1.5, because torch
never gets imported at run time. Text to phonemes is
misaki, Kokoro's own G2P, with espeak-ng for words it doesn't know.

Progress goes to stdout as one JSON object per line, prefixed with "RAZOR ":
    RAZOR {"event": "stage", "stage": "loading"}
    RAZOR {"event": "progress", "done": 3, "total": 7}
    RAZOR {"event": "done", "duration": 12.4, ...}
    RAZOR {"event": "error", "message": "..."}

Plan JSON:
    {"voice": "af_heart", "lang": "a", "rate": 1.0, "pitch": 0.0, "sample_rate": 48000,
     "loudness": -16.0, "chunks": [{"type": "speech", "text": "Hi there."},
                                   {"type": "pause", "secs": 0.5}, ...]}

voice.json:
    {"duration": 4.21, "sample_rate": 48000, "words": [{"start": 0.06, "end": 0.31, "text": "Hi"}],
     "voice": "af_heart", "rate": 1.0, "synth_secs": 1.9, "rtf": 0.45, "model": "kokoro-82m-v1.0"}

Word times come from Kokoro's own duration predictor (no Whisper pass), shifted by every pause and
trim, so they line up with the finished file.
"""
import json
import os
import re
import subprocess
import sys
import time

import numpy as np

# torch is in the venv only for setup.sh's one-time ONNX export. spaCy's thinc imports it
# whenever it can, and torch's bundled MKL sometimes runs AVX-512 code on the helper's i5-3550
# and dies with SIGILL (seen by the enhance job, 7 runs in 60). Nothing here needs torch, so it
# stays out: thinc treats the failed import as "no torch".
sys.modules.setdefault("torch", None)

HOME = os.environ.get("RAZOR_VOICE_HOME") or os.path.dirname(os.path.abspath(__file__))
MODELS = os.path.join(HOME, "models")
KOKORO_SR = 24000
MODEL = "kokoro-82m-v1.0"
MAX_PHONEMES = 510
# Silence kept before and after each spoken chunk when its ends are trimmed. Kokoro pads every
# chunk with its own silence (about 0.5 s across a chunk boundary against 0.2 s between sentences
# inside one), so chunks are trimmed and the planner's pauses set the real gap.
LEAD_PAD = 0.05
TAIL_PAD = 0.12
SILENCE_DB = -50.0
# Short fade on every chunk edge so stitched pieces never click.
EDGE_FADE = 0.004

PREVIEW_TEXT = "Hi, I'm {name}. Type your script, pick a voice, and your voiceover lands right on the timeline."


def emit(event, **kw):
    kw = {"event": event, **kw}
    print("RAZOR " + json.dumps(kw), flush=True)


class Engine:
    """Kokoro in ONNX Runtime plus misaki G2P, loaded once per process."""

    def __init__(self):
        import onnxruntime as ort

        with open(os.path.join(MODELS, "config.json"), encoding="utf-8") as f:
            self.vocab = json.load(f)["vocab"]
        so = ort.SessionOptions()
        so.intra_op_num_threads = max(1, min(4, os.cpu_count() or 4))
        so.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
        so.log_severity_level = 3
        self.sess = ort.InferenceSession(os.path.join(MODELS, "kokoro.onnx"), so, providers=["CPUExecutionProvider"])
        speed_type = next(i.type for i in self.sess.get_inputs() if i.name == "speed")
        self.speed_dtype = np.float64 if "double" in speed_type else np.float32
        self.g2ps = {}
        self.packs = {}

    def g2p(self, lang):
        if lang not in self.g2ps:
            from misaki import en

            try:
                from misaki import espeak

                fallback = espeak.EspeakFallback(british=lang == "b")
            except Exception:  # no espeak: unknown words are skipped instead of guessed
                fallback = None
            self.g2ps[lang] = en.G2P(trf=False, british=lang == "b", fallback=fallback, unk="")
        return self.g2ps[lang]

    def pack(self, voice):
        if voice not in self.packs:
            self.packs[voice] = np.load(os.path.join(MODELS, "voices", voice + ".npy")).astype(np.float32)
        return self.packs[voice]

    def infer(self, ps, voice, speed):
        ids = [0] + [self.vocab[p] for p in ps if p in self.vocab] + [0]
        ref = self.pack(voice)[len(ps) - 1].reshape(1, -1)
        feed = {
            "input_ids": np.array([ids], dtype=np.int64),
            "ref_s": ref,
            "speed": np.array(speed, dtype=self.speed_dtype),
        }
        wav, dur = self.sess.run(None, feed)
        return np.asarray(wav, dtype=np.float32).reshape(-1), np.asarray(dur).reshape(-1)


# Tokens to phoneme chunks and timestamps: the same rules as kokoro 0.9.4's KPipeline
# (en_tokenize, waterfall_last, join_timestamps), without torch.


def tokens_to_ps(tokens):
    return "".join(t.phonemes + (" " if t.whitespace else "") for t in tokens).strip()


# Cut points, strongest first: sentence ends (with the ellipsis), then colons and semicolons,
# then commas and the long dash (U+2014). A closing bracket or curly quote stays with its text.
def waterfall_last(tokens, next_count, waterfall=("!.?\u2026", ":;", ",\u2014"), bumps=(")", "\u201d")):
    for w in waterfall:
        z = next((i for i, t in reversed(list(enumerate(tokens))) if t.phonemes in set(w)), None)
        if z is None:
            continue
        z += 1
        if z < len(tokens) and tokens[z].phonemes in bumps:
            z += 1
        if next_count - len(tokens_to_ps(tokens[:z])) <= MAX_PHONEMES:
            return z
    return len(tokens)


def en_tokenize(tokens):
    """Group tokens into pieces of at most 510 phonemes, cut at the strongest punctuation."""
    tks, pcount = [], 0
    for t in tokens:
        t.phonemes = "" if t.phonemes is None else t.phonemes
        next_ps = t.phonemes + (" " if t.whitespace else "")
        next_pcount = pcount + len(next_ps.rstrip())
        if next_pcount > MAX_PHONEMES:
            z = waterfall_last(tks, next_pcount)
            yield tokens_to_ps(tks[:z]), tks[:z]
            tks = tks[z:]
            pcount = len(tokens_to_ps(tks))
            if not tks:
                next_ps = next_ps.lstrip()
        tks.append(t)
        pcount += len(next_ps)
    if tks:
        yield tokens_to_ps(tks), tks


def join_timestamps(tokens, pred_dur):
    """Stamp start_ts/end_ts (seconds) on each token from the predicted phoneme durations."""
    magic = 80  # half-frames: 600 samples a frame at 24 kHz is 1/40 s
    if not tokens or len(pred_dur) < 3:
        return
    left = right = 2 * max(0, int(pred_dur[0]) - 3)
    i = 1
    for t in tokens:
        if i >= len(pred_dur) - 1:
            break
        if not t.phonemes:
            if t.whitespace:
                i += 1
                left = right + int(pred_dur[i])
                right = left + int(pred_dur[i])
                i += 1
            continue
        j = i + len(t.phonemes)
        if j >= len(pred_dur):
            break
        t.start_ts = left / magic
        token_dur = int(pred_dur[i:j].sum())
        space_dur = int(pred_dur[j]) if t.whitespace else 0
        left = right + (2 * token_dur) + space_dur
        t.end_ts = left / magic
        right = left + space_dur
        i = j + (1 if t.whitespace else 0)


def tokens_to_words(tokens, offset):
    """Kokoro tokens (words and punctuation, each with start_ts/end_ts and the whitespace that
    follows it) to caption words: runs of tokens with no whitespace between them form one word
    ("Hello" + "," is "Hello,"), timed by the tokens that hold letters or digits. Runs of pure
    punctuation (a spaced dash) are dropped."""
    words, run = [], []

    def flush():
        if not run:
            return
        text = "".join(t.text for t in run).strip()
        timed = [
            t
            for t in run
            if getattr(t, "start_ts", None) is not None and getattr(t, "end_ts", None) is not None and any(c.isalnum() for c in t.text)
        ]
        if text and timed and any(c.isalnum() for c in text):
            words.append({"start": offset + float(timed[0].start_ts), "end": offset + float(timed[-1].end_ts), "text": text})
        run.clear()

    for t in tokens:
        run.append(t)
        if t.whitespace:
            flush()
    flush()
    return words


def speak(engine, lang, voice, text, rate):
    """One chunk of text: float32 audio at 24 kHz and its words (seconds from the chunk start)."""
    _, tokens = engine.g2p(lang)(text)
    pieces, words, t = [], [], 0.0
    for ps, tks in en_tokenize(tokens):
        if not ps:
            continue
        ps = ps[:MAX_PHONEMES]
        audio, dur = engine.infer(ps, voice, rate)
        for tk in tks:
            tk.start_ts = tk.end_ts = None
        join_timestamps(tks, dur)
        words.extend(tokens_to_words(tks, t))
        pieces.append(audio)
        t += len(audio) / KOKORO_SR
    audio = np.concatenate(pieces) if pieces else np.zeros(0, np.float32)
    return audio, words


def fade_edges(a):
    n = min(int(EDGE_FADE * KOKORO_SR), len(a) // 2)
    if n > 1:
        ramp = np.linspace(0.0, 1.0, n, dtype=np.float32)
        a[:n] *= ramp
        a[-n:] *= ramp[::-1]
    return a


def trim(audio, words, lead=LEAD_PAD, tail=TAIL_PAD):
    """Cut leading and trailing silence down to a small pad, moving the words with it."""
    if len(audio) == 0:
        return audio, words
    thr = 10 ** (SILENCE_DB / 20)
    loud = np.nonzero(np.abs(audio) > thr)[0]
    if len(loud) == 0:
        return audio, words
    first = max(0, int(loud[0]) - int(lead * KOKORO_SR))
    last = min(len(audio), int(loud[-1]) + int(tail * KOKORO_SR))
    if words:
        # Never cut into a word Kokoro says is there.
        first = min(first, int(max(0.0, words[0]["start"] - 0.01) * KOKORO_SR))
        last = max(last, int(words[-1]["end"] * KOKORO_SR) + 1)
    last = min(last, len(audio))
    shift = first / KOKORO_SR
    for w in words:
        w["start"] = max(0.0, w["start"] - shift)
        w["end"] = max(w["start"], w["end"] - shift)
    return audio[first:last], words


def finish(audio, out_wav, sample_rate, pitch, loudness):
    """24 kHz float audio to the finished WAV: pitch shift (rubberband keeps the length, so word
    times stay put), gain to `loudness` LUFS integrated (measured by a first EBU R128 pass), a
    peak limiter at -1.5 dBFS when the gain would clip (Kokoro's speech is peaky: it usually
    needs 3 to 5 dB of limiting to reach -16 LUFS), soxr resample, 16-bit PCM.

    The gain pass is volume + alimiter rather than loudnorm's own second pass: on the helper's
    ffmpeg 7.1.5, loudnorm followed by aresample aborts ("Assertion best_input >= 0 failed").
    For speech that fits, loudnorm's linear mode is this same constant gain anyway."""
    raw = out_wav + ".f32"
    audio.astype("<f4").tofile(raw)
    src = ["-f", "f32le", "-ar", str(KOKORO_SR), "-ac", "1", "-i", raw]
    pre = []
    if pitch and abs(pitch) > 0.01:
        pre.append("rubberband=pitch=%.6f:formant=preserved" % (2 ** (pitch / 12.0)))
    gain = []
    try:
        if loudness is not None and len(audio) > KOKORO_SR * 0.5:
            probe = ",".join(pre + ["loudnorm=I=%.1f:TP=-1.5:LRA=11:print_format=json" % loudness])
            p = subprocess.run(["ffmpeg", "-hide_banner", "-nostats", "-y", *src, "-af", probe, "-f", "null", "-"], capture_output=True, text=True)
            m = re.search(r"\{[^{}]*\"input_i\"[^{}]*\}", p.stderr)
            if m:
                st = json.loads(m.group(0))
                measured, peak = float(st["input_i"]), float(st["input_tp"])
                if measured > -70:
                    db = loudness - measured
                    gain.append("volume=%.2fdB" % db)
                    if peak + db > -1.5:
                        gain.append("alimiter=limit=%.4f:attack=5:release=50:level=false:latency=1" % (10 ** (-1.5 / 20)))
        chain = ",".join(pre + gain + ["aresample=%d:resampler=soxr" % sample_rate])
        p = subprocess.run(
            ["ffmpeg", "-hide_banner", "-nostats", "-loglevel", "error", "-y", *src, "-af", chain, "-c:a", "pcm_s16le", "-ar", str(sample_rate), "-ac", "1", out_wav],
            capture_output=True,
            text=True,
        )
        if p.returncode != 0:
            raise RuntimeError("ffmpeg: " + p.stderr.strip()[-400:])
    finally:
        if os.path.exists(raw):
            os.remove(raw)


def peak_mb():
    import resource

    return round(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1024.0, 1)


def wav_duration(path):
    import soundfile as sf

    info = sf.info(path)
    return info.frames / info.samplerate


def synth(plan_path, out_dir):
    with open(plan_path, encoding="utf-8") as f:
        plan = json.load(f)
    voice, lang = plan["voice"], plan.get("lang", plan["voice"][0])
    rate = float(plan.get("rate", 1.0))
    sample_rate = int(plan.get("sample_rate", 48000))
    chunks = plan["chunks"]
    os.makedirs(out_dir, exist_ok=True)
    emit("stage", stage="loading")
    t0 = time.time()
    engine = Engine()
    engine.g2p(lang)
    engine.pack(voice)
    load_secs = time.time() - t0
    emit("stage", stage="speaking")
    total = len(chunks)
    emit("progress", done=0, total=total)
    pieces, words, t = [], [], 0.0
    t1 = time.time()
    for i, ch in enumerate(chunks):
        if ch["type"] == "pause":
            n = int(round(float(ch["secs"]) * KOKORO_SR))
            pieces.append(np.zeros(n, np.float32))
            t += n / KOKORO_SR
        else:
            a, ws = speak(engine, lang, voice, ch["text"], rate)
            a, ws = trim(a, ws)
            a = fade_edges(a)
            for w in ws:
                w["start"] += t
                w["end"] += t
            words.extend(ws)
            pieces.append(a)
            t += len(a) / KOKORO_SR
        emit("progress", done=i + 1, total=total)
    synth_secs = time.time() - t1
    audio = np.concatenate(pieces) if pieces else np.zeros(0, np.float32)
    if len(audio) == 0 or not words:
        raise RuntimeError("nothing to say: the script has no speakable words")
    # A script that starts or ends with a pause keeps it; otherwise this changes nothing.
    audio, words = trim(audio, words) if chunks[0]["type"] != "pause" and chunks[-1]["type"] != "pause" else (audio, words)
    emit("stage", stage="finishing")
    out_wav = os.path.join(out_dir, "voice.wav")
    finish(audio, out_wav, sample_rate, float(plan.get("pitch", 0.0)), plan.get("loudness"))
    duration = wav_duration(out_wav)
    # Resampling can round the length by a sample; keep every word inside the file.
    for w in words:
        w["end"] = min(w["end"], duration)
        w["start"] = min(w["start"], w["end"])
    result = {
        "duration": duration,
        "sample_rate": sample_rate,
        "words": [{"start": round(w["start"], 4), "end": round(w["end"], 4), "text": w["text"]} for w in words],
        "voice": voice,
        "rate": rate,
        "model": MODEL,
        "load_secs": round(load_secs, 3),
        "synth_secs": round(synth_secs, 3),
        "rtf": round(synth_secs / max(duration, 1e-6), 4),
        "peak_mb": peak_mb(),
    }
    with open(os.path.join(out_dir, "voice.json"), "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False)
    emit("done", duration=duration, words=len(words), synth_secs=result["synth_secs"], rtf=result["rtf"], load_secs=result["load_secs"], peak_mb=result["peak_mb"])


def previews(out_dir, voices, names):
    os.makedirs(out_dir, exist_ok=True)
    emit("stage", stage="loading")
    engine = Engine()
    emit("stage", stage="speaking")
    emit("progress", done=0, total=len(voices))
    for n, v in enumerate(voices):
        lang = v[0]
        text = PREVIEW_TEXT.format(name=names.get(v, v.split("_", 1)[-1].title()))
        a, ws = speak(engine, lang, v, text, 1.0)
        a, ws = trim(fade_edges(a), ws)
        out = os.path.join(out_dir, v + ".wav")
        finish(a, out, 48000, 0.0, -16.0)
        emit("progress", done=n + 1, total=len(voices), voice=v, duration=wav_duration(out))
    emit("done", count=len(voices))


def check():
    import misaki
    import onnxruntime

    engine = Engine()
    voices = sorted(f[:-4] for f in os.listdir(os.path.join(MODELS, "voices")) if f.endswith(".npy"))
    emit("check", misaki=getattr(misaki, "__version__", "?"), onnxruntime=onnxruntime.__version__, model=MODEL, voices=voices, speed_input=str(engine.speed_dtype.__name__))


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    cmd = argv[1]
    try:
        if cmd == "synth":
            synth(argv[2], argv[3])
        elif cmd == "previews":
            names, vs = {}, []
            for a in argv[3:]:
                v, _, n = a.partition("=")
                vs.append(v)
                if n:
                    names[v] = n
            previews(argv[2], vs, names)
        elif cmd == "check":
            check()
        else:
            print(__doc__)
            return 2
    except Exception as e:  # every failure reaches Razor the same way
        emit("error", message="%s: %s" % (type(e).__name__, e))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
