"""Shared runtime for Razor's visual search on the helper: CLIP tokenizer, frame preprocessing and
the two ONNX towers. Needs only onnxruntime, numpy, Pillow and regex (ftfy if present), so it
starts fast and stays small in the helper's 4 GB.

Model folders (made by export_onnx.py) hold visual.onnx, text.onnx, model.json and the BPE vocab.
"""

import gzip
import html
import io
import json
import os
import sys
import time
from functools import lru_cache

import numpy as np

try:
    import regex as re
except ImportError:  # pragma: no cover
    sys.exit("clipcore needs the 'regex' module")

try:
    import ftfy
except ImportError:  # optional; only changes mojibake input
    ftfy = None

HOME = os.path.expanduser("~/razor/vsearch")
MODELS = os.path.join(HOME, "models")
DEFAULT_MODEL = "mobileclip2-s0"


def log(*a):
    print(*a, file=sys.stderr, flush=True)


def mem_available_mb():
    try:
        with open("/proc/meminfo") as f:
            for line in f:
                if line.startswith("MemAvailable:"):
                    return int(line.split()[1]) // 1024
    except OSError:
        pass
    return 1 << 20


def wait_for_memory(need_mb, timeout_s=120):
    """Block until the helper has `need_mb` free, or exit 75 (EX_TEMPFAIL) after `timeout_s`."""
    t0 = time.time()
    while True:
        free = mem_available_mb()
        if free >= need_mb:
            return free
        if time.time() - t0 > timeout_s:
            log(f"only {free} MB free on the helper, need {need_mb} MB")
            sys.exit(75)
        time.sleep(2)


# ------------------------------------------------------------------------------------------------
# Tokenizer: OpenAI CLIP BPE, same ids as open_clip's SimpleTokenizer (clean='lower').


@lru_cache()
def bytes_to_unicode():
    bs = list(range(ord("!"), ord("~") + 1)) + list(range(ord("\xa1"), ord("\xac") + 1)) + list(range(ord("\xae"), ord("\xff") + 1))
    cs = bs[:]
    n = 0
    for b in range(2**8):
        if b not in bs:
            bs.append(b)
            cs.append(2**8 + n)
            n += 1
    return dict(zip(bs, [chr(c) for c in cs]))


def _pairs(word):
    return {(a, b) for a, b in zip(word, word[1:])}


def _clean(text):
    if ftfy is not None:
        text = ftfy.fix_text(text)
    text = html.unescape(html.unescape(text)).strip()
    return " ".join(text.split()).strip().lower()


class Tokenizer:
    def __init__(self, bpe_path, context_length=77):
        self.byte_encoder = bytes_to_unicode()
        merges = gzip.open(bpe_path).read().decode("utf-8").split("\n")
        merges = [tuple(m.split()) for m in merges[1 : 49152 - 256 - 2 + 1]]
        vocab = list(self.byte_encoder.values())
        vocab = vocab + [v + "</w>" for v in vocab]
        vocab += ["".join(m) for m in merges]
        special = ["<start_of_text>", "<end_of_text>"]
        vocab += special
        self.encoder = {v: i for i, v in enumerate(vocab)}
        self.bpe_ranks = {m: i for i, m in enumerate(merges)}
        self.cache = {t: t for t in special}
        self.pat = re.compile(
            r"<start_of_text>|<end_of_text>|'s|'t|'re|'ve|'m|'ll|'d|[\p{L}]+|[\p{N}]|[^\s\p{L}\p{N}]+",
            re.IGNORECASE,
        )
        self.sot, self.eot = self.encoder[special[0]], self.encoder[special[1]]
        self.context_length = context_length

    def bpe(self, token):
        if token in self.cache:
            return self.cache[token]
        word = tuple(token[:-1]) + (token[-1] + "</w>",)
        pairs = _pairs(word)
        if not pairs:
            return token + "</w>"
        while True:
            bigram = min(pairs, key=lambda p: self.bpe_ranks.get(p, float("inf")))
            if bigram not in self.bpe_ranks:
                break
            first, second = bigram
            new, i = [], 0
            while i < len(word):
                try:
                    j = word.index(first, i)
                except ValueError:
                    new.extend(word[i:])
                    break
                new.extend(word[i:j])
                i = j
                if word[i] == first and i < len(word) - 1 and word[i + 1] == second:
                    new.append(first + second)
                    i += 2
                else:
                    new.append(word[i])
                    i += 1
            word = tuple(new)
            if len(word) == 1:
                break
            pairs = _pairs(word)
        out = " ".join(word)
        self.cache[token] = out
        return out

    def encode(self, text):
        ids = []
        for token in re.findall(self.pat, _clean(text)):
            token = "".join(self.byte_encoder[b] for b in token.encode("utf-8"))
            ids.extend(self.encoder[t] for t in self.bpe(token).split(" "))
        return ids

    def __call__(self, texts):
        if isinstance(texts, str):
            texts = [texts]
        out = np.zeros((len(texts), self.context_length), dtype=np.int64)
        for i, t in enumerate(texts):
            ids = [self.sot] + self.encode(t) + [self.eot]
            if len(ids) > self.context_length:
                ids = ids[: self.context_length]
                ids[-1] = self.eot
            out[i, : len(ids)] = ids
        return out


# ------------------------------------------------------------------------------------------------
# Model


def model_dir(name=None):
    name = name or DEFAULT_MODEL
    d = name if os.path.isabs(name) else os.path.join(MODELS, name)
    if not os.path.exists(os.path.join(d, "model.json")):
        log(f"model {name} is not installed at {d}; run helper/vsearch/setup.sh")
        sys.exit(2)
    return d


def load_meta(d):
    with open(os.path.join(d, "model.json")) as f:
        return json.load(f)


def session(path, threads=4):
    import onnxruntime as ort

    so = ort.SessionOptions()
    so.intra_op_num_threads = threads
    so.inter_op_num_threads = 1
    so.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
    return ort.InferenceSession(path, sess_options=so, providers=["CPUExecutionProvider"])


class TextTower:
    def __init__(self, d, threads=2):
        self.meta = load_meta(d)
        self.tok = Tokenizer(os.path.join(d, "bpe_simple_vocab_16e6.txt.gz"), self.meta["context_length"])
        self.sess = session(os.path.join(d, "text.onnx"), threads)

    def embed(self, texts):
        if not texts:
            return np.zeros((0, self.meta["dim"]), dtype=np.float32)
        return self.sess.run(None, {"tokens": self.tok(texts)})[0].astype(np.float32)


class ImageTower:
    def __init__(self, d, threads=4, fit="pad"):
        self.meta = load_meta(d)
        self.sess = session(os.path.join(d, "visual.onnx"), threads)
        self.size = int(self.meta["size"])
        self.mean = np.array(self.meta["mean"], dtype=np.float32).reshape(3, 1, 1)
        self.std = np.array(self.meta["std"], dtype=np.float32).reshape(3, 1, 1)
        self.fit = fit

    def prepare(self, jpeg_bytes, views=1):
        """Model inputs for one frame: the whole frame (per `fit`), then for views=3 the two
        squares at either end of its long side (left/right for landscape, top/bottom for
        portrait), which see small things and split screens at full model resolution."""
        from PIL import Image

        im = Image.open(io.BytesIO(jpeg_bytes)).convert("RGB")
        out = [self._fit(im, self.fit)]
        if views >= 3:
            w, h = im.size
            m = min(w, h)
            ends = [(0, 0, m, m), (w - m, h - m, w, h)]
            out += [self._fit(im.crop(b), "squash") for b in ends]
        return out

    def _fit(self, im, fit):
        from PIL import Image

        s = self.size
        resample = Image.BICUBIC if self.meta.get("interpolation", "bicubic") == "bicubic" else Image.BILINEAR
        w, h = im.size
        if fit == "squash":
            im = im.resize((s, s), resample)
        elif fit == "crop":
            k = s / min(w, h)
            im = im.resize((max(s, round(w * k)), max(s, round(h * k))), resample)
            w, h = im.size
            l, t = (w - s) // 2, (h - s) // 2
            im = im.crop((l, t, l + s, t + s))
        else:  # pad: whole frame, letterboxed onto black
            k = s / max(w, h)
            nw, nh = max(1, round(w * k)), max(1, round(h * k))
            canvas = Image.new("RGB", (s, s), (0, 0, 0))
            canvas.paste(im.resize((nw, nh), resample), ((s - nw) // 2, (s - nh) // 2))
            im = canvas
        a = np.asarray(im, dtype=np.float32).transpose(2, 0, 1) / 255.0
        return (a - self.mean) / self.std

    def embed_arrays(self, arrays):
        if not arrays:
            return np.zeros((0, self.meta["dim"]), dtype=np.float32)
        return self.sess.run(None, {"pixels": np.stack(arrays).astype(np.float32)})[0].astype(np.float32)
