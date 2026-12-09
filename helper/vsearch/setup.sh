#!/bin/bash
# One-time setup of Razor's visual search on the render helper. Idempotent; run it from the
# folder holding these scripts (Razor copies them to ~/razor/vsearch):
#
#   bash ~/razor/vsearch/setup.sh [model key] [open_clip name] [pretrained tag]
#
# Defaults to MobileCLIP2-S0 (dfndr2b). Everything lands in ~/razor/vsearch:
#   rt/      runtime venv: onnxruntime, numpy, Pillow, regex, ftfy (no torch, starts in ~1 s)
#   venv/    export venv: open_clip + timm, reusing torch from ~/cb through a .pth (export only)
#   models/<key>/  visual.onnx, text.onnx, model.json, BPE vocab
#   hf/      Hugging Face download cache
# The export runs under the shared helper lock.
set -euo pipefail
KEY="${1:-mobileclip2-s0}"
NAME="${2:-MobileCLIP2-S0}"
TAG="${3:-dfndr2b}"
HOME_DIR="$HOME/razor/vsearch"
cd "$HOME_DIR"
mkdir -p tmp models
export TMPDIR="$HOME_DIR/tmp" HF_HOME="$HOME_DIR/hf"

if [ ! -x rt/bin/python ]; then
  python3 -m venv rt
  rt/bin/pip install --no-cache-dir -q onnxruntime numpy pillow regex ftfy
fi

if [ ! -f "models/$KEY/model.json" ]; then
  if [ ! -x venv/bin/python ]; then
    python3 -m venv venv
    echo "$HOME/cb/lib/python3.13/site-packages" > venv/lib/python3.13/site-packages/zz_cb.pth
    venv/bin/pip install --no-cache-dir -q torchvision==0.21.0 --index-url https://download.pytorch.org/whl/cpu
    venv/bin/pip install --no-cache-dir -q open_clip_torch timm ftfy onnxscript
  fi
  flock -w 3600 "$HOME/razor-helper.lock" venv/bin/python export_onnx.py "$NAME" "$TAG" "models/$KEY"
fi
rm -rf tmp/*
echo "vsearch ready: models/$KEY"
