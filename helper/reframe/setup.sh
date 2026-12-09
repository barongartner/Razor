#!/usr/bin/env bash
# One-time setup of the Auto Reframe subject detector on the render helper. Safe to run again:
# every step is skipped when its result is already there.
#
#   ~/razor/reframe/venv            runtime: numpy + onnxruntime (CPU)
#   ~/razor/reframe/models/*.onnx   person + pose detector exported from Ultralytics
#
# The export needs torch and ultralytics. They go in a throwaway venv that is deleted once the
# .onnx file exists, so the stick only keeps the small runtime.
#
# Usage: bash setup.sh [model]     (default yolo26n-pose; yolo11n-pose also works)
set -euo pipefail
R="$HOME/razor/reframe"
MODEL="${1:-yolo26n-pose}"
mkdir -p "$R/models" "$R/tmp" "$R/cache"
export TMPDIR="$R/tmp"

if [ ! -x "$R/venv/bin/python" ] || ! "$R/venv/bin/python" -c "import numpy, onnxruntime" 2>/dev/null; then
  echo "setup: runtime venv"
  rm -rf "$R/venv"
  python3 -m venv "$R/venv"
  "$R/venv/bin/pip" install -q --no-cache-dir numpy onnxruntime
fi

if [ ! -s "$R/models/$MODEL.onnx" ]; then
  echo "setup: exporting $MODEL to ONNX"
  E="$R/export-venv"
  rm -rf "$E"
  python3 -m venv "$E"
  "$E/bin/pip" install -q --no-cache-dir torch torchvision --index-url https://download.pytorch.org/whl/cpu
  "$E/bin/pip" install -q --no-cache-dir ultralytics onnx
  W="$R/tmp/export"
  rm -rf "$W" && mkdir -p "$W"
  (cd "$W" && YOLO_AUTOINSTALL=false YOLO_OFFLINE=0 "$E/bin/python" - "$MODEL" <<'EOF'
import os, shutil, sys
from ultralytics import YOLO
name = sys.argv[1]
m = YOLO(name + ".pt")
out = m.export(format="onnx", dynamic=True, simplify=False, imgsz=640)
if os.path.abspath(out) != os.path.abspath(name + ".onnx"):
    shutil.copy(out, name + ".onnx")
print("exported", out)
EOF
  )
  mv "$W/$MODEL.onnx" "$R/models/$MODEL.onnx"
  rm -rf "$W" "$E"
fi

"$R/venv/bin/python" - "$R/models/$MODEL.onnx" <<'EOF'
import sys, onnxruntime as ort
s = ort.InferenceSession(sys.argv[1], providers=["CPUExecutionProvider"])
print("setup: ok", [(i.name, i.shape) for i in s.get_inputs()], [(o.name, o.shape) for o in s.get_outputs()])
EOF
