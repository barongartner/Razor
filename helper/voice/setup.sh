#!/usr/bin/env bash
# One-time setup of the Speech Generator on the render helper. Safe to run again: every step is
# skipped when its result is already there.
#
#   ~/razor/voice/venv              onnxruntime + misaki (Kokoro's G2P) + spaCy + soundfile, and
#                                   torch + kokoro, which only the one-time ONNX export uses
#   ~/razor/voice/hf                Hugging Face cache: the hexgrad/Kokoro-82M download
#   ~/razor/voice/models/           kokoro.onnx (waveform + phoneme durations), config.json,
#                                   voices/<id>.npy
#   ~/razor/voice/razor_tts.py      the generator (Razor uploads it before each job)
#
# Kokoro-82M is an 82M parameter TTS model (Apache 2.0). Its duration predictor gives word
# timestamps for free, so no Whisper pass is needed. Run time is ONNX Runtime on the CPU
# (measured 2026-12-08 on the helper's i5-3550): speaks at 0.65x realtime, loads in about 3 s,
# peaks around 0.8 GB of RAM.
#
# Usage: bash setup.sh
set -euo pipefail
R="$HOME/razor/voice"
mkdir -p "$R/hf" "$R/tmp" "$R/jobs" "$R/models/voices"
export TMPDIR="$R/tmp"
export HF_HOME="$R/hf"

VOICES="af_heart af_bella af_nicole af_sarah am_michael am_fenrir am_puck bf_emma bf_isabella bm_george bm_fable"

if [ ! -x "$R/venv/bin/python" ]; then
  echo "setup: venv"
  python3 -m venv "$R/venv"
  "$R/venv/bin/pip" install -q --no-cache-dir --upgrade pip
fi

if ! "$R/venv/bin/python" -c "import torch" 2>/dev/null; then
  echo "setup: torch (CPU)"
  # The CPU wheel is a fraction of the default CUDA one.
  "$R/venv/bin/pip" install -q --no-cache-dir torch --index-url https://download.pytorch.org/whl/cpu
fi

if ! "$R/venv/bin/python" -c "import kokoro, misaki, spacy, soundfile, num2words, onnx, onnxruntime" 2>/dev/null; then
  echo "setup: kokoro + misaki + onnxruntime"
  # kokoro 0.9.4 and misaki say Python < 3.13, but they're plain Python and run fine on the
  # helper's 3.13 (checked 2026-12-08). So they go in without their own dependency lists, which
  # would drag in spacy-curated-transformers (only for the big transformer spaCy model, unused
  # here) and send pip off building an old spaCy from source.
  "$R/venv/bin/pip" install -q --no-cache-dir --only-binary=:all: \
    huggingface-hub loguru numpy transformers addict regex espeakng-loader num2words phonemizer-fork spacy soundfile onnx onnxruntime
  "$R/venv/bin/pip" install -q --no-cache-dir --no-deps --ignore-requires-python "kokoro==0.9.4" "misaki==0.9.4"
fi

if ! "$R/venv/bin/python" -c "import en_core_web_sm" 2>/dev/null; then
  echo "setup: spaCy English model (misaki tags parts of speech with it)"
  "$R/venv/bin/python" -m spacy download en_core_web_sm 2>&1 | tail -1 || \
    "$R/venv/bin/pip" install -q --no-cache-dir en_core_web_sm
fi

echo "setup: Kokoro-82M weights, voices, ONNX export"
"$R/venv/bin/python" - "$R/models" $VOICES <<'EOF' 2>&1 | grep -v -i -E "warn|nnpack|super\(\)|weightnorm"
import os, shutil, sys, warnings
warnings.filterwarnings("ignore")
from huggingface_hub import hf_hub_download
out, voices = sys.argv[1], sys.argv[2:]
repo = "hexgrad/Kokoro-82M"
shutil.copy(hf_hub_download(repo_id=repo, filename="config.json"), os.path.join(out, "config.json"))
todo = [v for v in voices if not os.path.exists(os.path.join(out, "voices", v + ".npy"))]
onnx_path = os.path.join(out, "kokoro.onnx")
if todo or not os.path.exists(onnx_path):
    import numpy as np
    import torch
    for v in todo:
        pack = torch.load(hf_hub_download(repo_id=repo, filename=f"voices/{v}.pt"), weights_only=True)
        np.save(os.path.join(out, "voices", v + ".npy"), pack.float().numpy())
    if not os.path.exists(onnx_path):
        from kokoro import KModel
        from kokoro.model import KModelForONNX
        # disable_complex swaps torch.stft's complex output for a real-valued STFT, which the
        # ONNX exporter can handle. The exported graph returns the waveform and the per-phoneme
        # durations that word timestamps come from, and takes speed as an input.
        m = KModelForONNX(KModel(repo_id=repo, disable_complex=True).eval()).eval()
        ids = torch.LongTensor([[0] + [50] * 60 + [0]])
        tmp = onnx_path + ".part"
        torch.onnx.export(
            m, (ids, torch.randn(1, 256), 1.0), tmp,
            input_names=["input_ids", "ref_s", "speed"], output_names=["waveform", "duration"],
            dynamic_axes={"input_ids": {1: "n"}, "waveform": {0: "samples"}, "duration": {0: "n"}},
            opset_version=17, dynamo=False,
        )
        os.replace(tmp, onnx_path)
print("setup: models ready")
EOF

"$R/venv/bin/python" "$R/razor_tts.py" check 2>/dev/null || true
rm -rf "$R/tmp"/*
echo "setup: done"
