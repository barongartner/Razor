#!/usr/bin/env bash
# Runs one Speech Generator job on the render helper. Razor uploads this next to razor_tts.py.
#
#   bash run_job.sh <job dir> <razor_tts.py args...>
#
# Waits its turn on ~/razor-helper.lock, or RAZOR_VOICE_LOCK when set (export, analysis and the
# other helper tools hold the same lock, so the 4 GB box runs one heavy job at a time). Gives up
# after RAZOR_VOICE_LOCK_WAIT seconds (30 minutes) so a stuck job elsewhere can't hang Razor
# forever. Holding the lock, it waits at most 2 minutes for RAZOR_VOICE_MIN_MB of free RAM (jobs
# that skip the lock), then runs razor_tts.py in the job folder under `timeout`
# (RAZOR_VOICE_TIMEOUT seconds, which Razor sets from the script's length), so the lock is never
# held long. Progress lines go to stdout; Python's warnings go to err.log.
#
# Cancel: Razor kills the pid in `pid` (timeout, which passes the signal on to Python) and the
# children of the pid in `wait.pid` (flock, while it's still waiting).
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
  for i in $(seq 24); do
    m=$(awk "/MemAvailable/ {print int(\$2 / 1024)}" /proc/meminfo)
    [ "$m" -ge "${RAZOR_VOICE_MIN_MB:-1200}" ] && break
    [ "$i" = 24 ] && exit 76
    echo "RAZOR {\"event\": \"stage\", \"stage\": \"waiting\", \"mem_mb\": $m}"
    sleep 5
  done
  echo $$ > pid
  # torch never loads here (razor_tts.py keeps it out), but if anything did pull in its MKL,
  # these keep it off the AVX-512 code paths that crash this CPU.
  export HF_HUB_OFFLINE=1 OMP_NUM_THREADS=4 MKL_CBWR=AVX MKL_ENABLE_INSTRUCTIONS=AVX RAZOR_VOICE_HOME="$R"
  exec timeout --kill-after=10 "${RAZOR_VOICE_TIMEOUT:-900}" nice -n 5 "$R/venv/bin/python" -u "$R/razor_tts.py" "$@"
' run_job "$R" "$@" 2> err.log
rc=$?
case "$rc" in
  75) echo 'RAZOR {"event": "error", "message": "the helper stayed busy with other jobs for 30 minutes, try again in a bit"}' ;;
  76) echo 'RAZOR {"event": "error", "message": "the helper is short on RAM (something else is using it), try again in a bit"}' ;;
  124) echo "RAZOR {\"event\": \"error\", \"message\": \"the helper took longer than ${RAZOR_VOICE_TIMEOUT:-900} s and was stopped\"}" ;;
  137) echo 'RAZOR {"event": "error", "message": "the job was killed on the helper (out of RAM?)"}' ;;
esac
exit "$rc"
