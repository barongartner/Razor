#!/bin/bash
# Installs Razor's AI mask runtime on the render helper, all under ~/razor/segment:
#   venv/    onnxruntime (CPU), numpy, OpenCV headless, PyAV
#   models/  RVM MobileNetV3 and MobileSAM, ONNX
# Safe to run again; it only fills in what's missing. razor-segment uploads segment.py and this
# file, then runs it when the venv or a model is missing.
set -euo pipefail
R="$HOME/razor/segment"
mkdir -p "$R/models" "$R/pip-cache"
[ -x "$R/venv/bin/python" ] || python3 -m venv "$R/venv"
if ! "$R/venv/bin/python" -c "import onnxruntime, numpy, cv2, av" 2>/dev/null; then
  PIP_CACHE_DIR="$R/pip-cache" "$R/venv/bin/pip" install -q \
    onnxruntime==1.32.0 numpy==2.5.5 opencv-python-headless==5.1.0.95 av==19.0.2
fi
"$R/venv/bin/python" "$R/segment.py" fetch-models
echo "segment runtime ready"
