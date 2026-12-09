#!/usr/bin/env bash
# Runs one Speech Generator job on the render helper. Razor uploads this next to razor_tts.py.
#
#   bash run_job.sh <job dir> <razor_tts.py args...>
#
# Waits its turn on ~/razor-helper.lock (export, analysis and the other helper tools hold the
# same lock, so the 4 GB box runs one heavy job at a time), then waits until at least
# RAZOR_VOICE_MIN_MB of RAM is free (other jobs that skip the lock), then runs razor_tts.py in the
# job folder. Progress lines go to stdout; Python's own warnings go to err.log. The pid file lets
# Razor cancel: `pkill -P $(cat pid)` stops the Python process under flock.
set -u
R="$HOME/razor/voice"
cd "$1" || exit 1
shift
echo $$ > pid
echo 'RAZOR {"event": "stage", "stage": "waiting"}'
exec flock "$HOME/razor-helper.lock" bash -c '
  R="$1"; shift
  for i in $(seq 120); do
    m=$(awk "/MemAvailable/ {print int(\$2 / 1024)}" /proc/meminfo)
    [ "$m" -ge "${RAZOR_VOICE_MIN_MB:-1200}" ] && break
    echo "RAZOR {\"event\": \"stage\", \"stage\": \"waiting\", \"mem_mb\": $m}"
    sleep 5
  done
  export HF_HUB_OFFLINE=1 OMP_NUM_THREADS=4 RAZOR_VOICE_HOME="$R"
  exec nice -n 5 "$R/venv/bin/python" -u "$R/razor_tts.py" "$@"
' run_job "$R" "$@" 2> err.log
