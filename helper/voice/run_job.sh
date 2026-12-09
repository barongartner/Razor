#!/usr/bin/env bash
# Runs one Speech Generator job on the render helper. Razor uploads this next to razor_tts.py.
#
#   bash run_job.sh <job dir> <razor_tts.py args...>
#
# Waits its turn on ~/razor-helper.lock, or RAZOR_VOICE_LOCK when set (export, analysis and the
# other helper tools hold the same lock, so the 4 GB box runs one heavy job at a time), gives up after
# RAZOR_VOICE_LOCK_WAIT seconds (30 minutes) so a stuck job elsewhere can't hang Razor forever,
# then waits until RAZOR_VOICE_MIN_MB of RAM is free (for jobs that skip the lock), then runs
# razor_tts.py in the job folder. Progress lines go to stdout; Python's warnings go to err.log.
#
# Cancel: Razor kills the pid in `pid` (Python itself, once it has the lock) and the children
# of the pid in `wait.pid` (flock, while it's still waiting).
set -u
R="$HOME/razor/voice"
LOCK="${RAZOR_VOICE_LOCK:-$HOME/razor-helper.lock}"
cd "$1" || exit 1
shift
echo $$ > wait.pid
# Jobs holding or queued on the lock, so Razor can say how many are ahead.
ino=$(stat -c %i "$LOCK" 2>/dev/null || echo none)
ahead=$(grep -c ":$ino " /proc/locks 2>/dev/null)
echo "RAZOR {\"event\": \"stage\", \"stage\": \"waiting\", \"ahead\": ${ahead:-0}}"
flock -w "${RAZOR_VOICE_LOCK_WAIT:-1800}" -E 75 "$LOCK" bash -c '
  R="$1"; shift
  for i in $(seq 120); do
    m=$(awk "/MemAvailable/ {print int(\$2 / 1024)}" /proc/meminfo)
    [ "$m" -ge "${RAZOR_VOICE_MIN_MB:-1200}" ] && break
    echo "RAZOR {\"event\": \"stage\", \"stage\": \"waiting\", \"mem_mb\": $m}"
    sleep 5
  done
  echo $$ > pid
  export HF_HUB_OFFLINE=1 OMP_NUM_THREADS=4 RAZOR_VOICE_HOME="$R"
  exec nice -n 5 "$R/venv/bin/python" -u "$R/razor_tts.py" "$@"
' run_job "$R" "$@" 2> err.log
rc=$?
if [ "$rc" = 75 ]; then
  echo 'RAZOR {"event": "error", "message": "the helper stayed busy with other jobs for 30 minutes, try again in a bit"}'
fi
exit "$rc"
