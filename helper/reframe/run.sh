#!/usr/bin/env bash
# Runs one subject detection on the render helper. razor-reframe's DetectJob calls it over SSH:
#
#   bash run.sh <media file> <out json> [detect.py options...]
#
# Sets the detector up on first use, waits its turn on ~/razor-helper.lock (one heavy job at a
# time on this box) and for enough free RAM, then runs detect.py at low priority. Prints
# "STATUS ..." and "PROGRESS ..." lines for the main PC.
set -uo pipefail
R="$HOME/razor/reframe"
LOCK="$HOME/razor-helper.lock"
cd "$R" || exit 1
if [ ! -s models/yolo26n-pose.onnx ] || ! venv/bin/python -c "import numpy, onnxruntime" 2>/dev/null; then
  echo "STATUS setting up the detector (first run only, a few minutes)"
  flock "$LOCK" bash setup.sh >&2 || { echo "STATUS detector setup failed"; exit 3; }
fi
# Uploaded media and results nobody used for two weeks go.
find media cache -type f -mtime +14 -delete 2>/dev/null
touch "$1" 2>/dev/null
flock -n "$LOCK" true || echo "STATUS waiting for the helper (another job is running)"
exec flock "$LOCK" bash -c '
  while [ "$(awk "/MemAvailable/{print int(\$2/1024)}" /proc/meminfo)" -lt 700 ]; do
    echo "STATUS waiting for free RAM on the helper"; sleep 5
  done
  echo "STATUS detecting"
  exec nice -n 5 venv/bin/python -u detect.py --input "$0" --out "$1" "${@:2}"' "$@"
