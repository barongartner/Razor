#!/usr/bin/env bash
# Build razor-cli on the render helper (10.0.0.9) and install it to ~/razor/bin/razor-cli.
# Run from Git Bash on the main PC:
#
#   bash helper/deploy.sh             install deps if missing, sync source, build, install, smoke test
#   bash helper/deploy.sh --test      also run razor-core and razor-cli tests there (GPU tests included)
#   bash helper/deploy.sh --setup     only install build deps and the Rust toolchain
#   bash helper/deploy.sh --attach    reattach to a deploy still running on the helper
#   bash helper/deploy.sh --jobs N    cargo -j N (default 2; the helper has 4 GB RAM)
#
# Idempotent: packages and Rust install only when missing, the source sync keeps file times
# so cargo rebuilds only what changed, and the new binary replaces the old one atomically.
# The build runs detached on the helper (a dropped SSH session doesn't kill it) and queues
# behind other heavy helper work on ~/razor-helper.lock. Output also goes to
# F:\Space\Razor\Build\helper-deploy.log.
#
# On the helper:
#   ~/razor/src       source mirror (Cargo.toml, Cargo.lock, crates/, vendor/, assets/fonts/, helper/)
#   ~/razor/target    cargo target dir
#   ~/razor/bin       razor-cli, razor-cli.version
#   ~/razor/smoke     smoke test outputs (test-frame.png, demo-*.png)
#   ~/razor/deploy    the remote half of this script, its log, pid and exit code
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOG="/f/Space/Razor/Build/helper-deploy.log"
CONF="/f/Space/Render Helper/helper.conf"
HOST=10.0.0.9
if [ -f "$CONF" ]; then h="$(grep -m1 '^HOST=' "$CONF" | cut -d= -f2 || true)"; [ -n "$h" ] && HOST="$h"; fi
KEY="$HOME/.ssh/render_helper"
SSHO=(-i "$KEY" -o BatchMode=yes -o ConnectTimeout=8 -o ServerAliveInterval=15 -o ServerAliveCountMax=4
      -o StrictHostKeyChecking=accept-new -o KexAlgorithms=mlkem768x25519-sha256,sntrup761x25519-sha512)
RUST_VERSION=1.100.1   # same as the main PC's toolchain
JOBS=2

r(){ ssh "${SSHO[@]}" "baron@$HOST" "$@"; }

mode=deploy; test=0
while [ $# -gt 0 ]; do
  case "$1" in
    --test) test=1;;
    --setup) mode=setup;;
    --attach) mode=attach;;
    --jobs) JOBS="$2"; shift;;
    -h|--help) sed -n '2,25p' "$0"; exit 0;;
    *) echo "deploy.sh: unknown option $1" >&2; exit 2;;
  esac
  shift
done

mkdir -p "$(dirname "$LOG")"
exec > >(tee -a "$LOG") 2>&1
REV="$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"
git -C "$ROOT" diff --quiet HEAD 2>/dev/null || REV="$REV+dirty"
echo "===== $(date '+%Y-%m-%d %H:%M:%S') deploy.sh mode=$mode test=$test jobs=$JOBS rev=$REV host=$HOST"

# Follow the remote log until the remote half exits; sets RC to its exit code.
stream(){
  local t; t="$(mktemp)"
  r 'D=~/razor/deploy; tail -n +1 -F $D/remote.log --pid=$(cat $D/pid) 2>/dev/null; while kill -0 $(cat $D/pid) 2>/dev/null; do sleep 1; done; echo "exit=$(cat $D/exit 2>/dev/null || echo 1)"' | tee "$t" || true
  RC="$(tail -1 "$t" | sed -n 's/^exit=//p')"
  rm -f "$t"
}

running(){ r 'p=$(cat ~/razor/deploy/pid 2>/dev/null) && kill -0 $p 2>/dev/null'; }

r true || { echo "deploy.sh: helper $HOST not answering (try: bash \"/f/Space/Render Helper/helper.sh\" find)"; exit 1; }

if [ "$mode" = attach ]; then
  stream; echo "===== remote exit ${RC:-?}"; [ "${RC:-1}" = 0 ]; exit
fi
if running; then echo "deploy.sh: a deploy is already running on the helper; use --attach"; exit 1; fi

if [ "$mode" = deploy ]; then
  manifest="$(mktemp)"
  ( cd "$ROOT" && git ls-files -co --exclude-standard -- Cargo.toml Cargo.lock crates vendor assets/fonts helper | while IFS= read -r f; do [ -f "$f" ] && printf '%s\n' "$f"; done ) > "$manifest"
  echo "--- sending $(wc -l < "$manifest") files"
  ( cd "$ROOT" && tar -cf - -T "$manifest" ) | r 'mkdir -p ~/razor/src && tar -C ~/razor/src -xf -'
  r 'cat > ~/razor/src/.manifest' < "$manifest"
  rm -f "$manifest"
fi

r 'mkdir -p ~/razor/deploy && cat > ~/razor/deploy/remote.sh' <<'REMOTE'
#!/bin/bash
# Remote half of helper/deploy.sh. Args: mode test rust_version jobs rev
mode="$1"; test="$2"; rust="$3"; jobs="$4"; rev="$5"
set -euo pipefail
D=~/razor/deploy
trap 'echo $? > $D/exit' EXIT
echo "== helper $(date '+%F %T') mode=$mode test=$test rev=$rev"
free -m | sed -n 1,2p
df -h ~ | tail -1
avail=$(df --output=avail -m ~ | tail -1 | tr -d ' ')
[ "$avail" -gt 8000 ] || { echo "only ${avail} MB free on the stick, not building"; exit 1; }
echo "== waiting for ~/razor-helper.lock"
exec 9>~/razor-helper.lock
flock 9
echo "== got the lock"

# libasound2-dev: razor-audio (linked for export mixing) pulls in cpal, which needs ALSA headers.
pkgs="build-essential pkg-config clang libclang-dev libavcodec-dev libavformat-dev libavutil-dev libswscale-dev libswresample-dev libavfilter-dev libavdevice-dev libasound2-dev libvulkan1 mesa-vulkan-drivers libegl1 libgles2"
need=""
for p in $pkgs; do dpkg -s "$p" >/dev/null 2>&1 || need="$need $p"; done
if [ -n "$need" ]; then
  echo "== apt install$need"
  sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $need
else
  echo "== build deps present"
fi

if [ ! -x ~/.cargo/bin/rustup ]; then
  echo "== installing rustup + Rust $rust"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$rust" --no-modify-path
fi
. ~/.cargo/env
rustup toolchain list | grep -q "^$rust" || rustup toolchain install "$rust" --profile minimal
rustup default "$rust" >/dev/null
rustc --version
pkg-config --modversion libavcodec libavformat libavutil | paste -sd' ' | sed 's/^/libavcodec libavformat libavutil: /'
if [ "$mode" = setup ]; then echo "== setup done"; exit 0; fi

cd ~/razor/src
if [ -f .manifest ]; then
  have="$(mktemp)"; want="$(mktemp)"
  find Cargo.toml Cargo.lock crates vendor assets/fonts helper -type f 2>/dev/null | LC_ALL=C sort > "$have"
  LC_ALL=C sort .manifest > "$want"
  LC_ALL=C comm -23 "$have" "$want" | while IFS= read -r f; do echo "removing stale $f"; rm -f -- "$f"; done
  rm -f "$have" "$want"
fi

export CARGO_TARGET_DIR=~/razor/target CARGO_INCREMENTAL=0
# Thin LTO on 4 GB of RAM is slow and risks the OOM killer; plain release is close enough.
export CARGO_PROFILE_RELEASE_LTO=false
t0=$(date +%s)
nice -n 10 cargo build --release -p razor-cli -j "$jobs"
echo "== build took $(( $(date +%s) - t0 ))s"
if [ "$test" = 1 ]; then
  t0=$(date +%s)
  RAZOR_GPU_TESTS=1 nice -n 10 cargo test --release -p razor-core -p razor-cli -j "$jobs"
  echo "== tests took $(( $(date +%s) - t0 ))s"
fi

mkdir -p ~/razor/bin
install -m 755 "$CARGO_TARGET_DIR/release/razor-cli" ~/razor/bin/razor-cli.new
mv -f ~/razor/bin/razor-cli.new ~/razor/bin/razor-cli
echo "$rev $(date '+%F %T')" > ~/razor/bin/razor-cli.version

echo "== smoke test"
export RAZOR_QUIET=1
S=~/razor/smoke
mkdir -p "$S"
~/razor/bin/razor-cli info | tail -1
~/razor/bin/razor-cli test-frame "$S/test-frame.png" | tail -1
~/razor/bin/razor-cli demo "$S/demo.razorproj" > /dev/null
# Every renderer must agree on the demo: razor-render (gpu, the default), the CPU compositor
# and the matte-only GPU fallback.
for rn in gpu cpu fallback; do
  for tc in "1 214,40,40,255" "3 233,115,56,255" "7 20,33,61,255"; do
    set -- $tc
    line="$(~/razor/bin/razor-cli render-frame "$S/demo.razorproj" "$1" "$S/demo-$rn-$1.png" --size 270x480 --renderer $rn | tail -1)"
    echo "$line"
    case "$line" in *"\"center_rgba\":[$2]"*) ;; *) echo "SMOKE FAIL: $rn demo frame at $1 s should be $2"; exit 1;; esac
  done
done

# A project naming a Windows media path: the remap must find it, razor-render and the CPU
# compositor must draw the media (the middle SMPTE bar, green, lands in the center), the matte
# fallback must refuse it (not draw it wrong), and a missing file must stop the job.
mkdir -p "$S/media"
[ -s "$S/media/bars.mp4" ] || ffmpeg -hide_banner -loglevel error -y -f lavfi -i smptebars=size=320x180:rate=30:duration=3 -c:v libx264 -preset ultrafast -pix_fmt yuv420p "$S/media/bars.mp4"
~/razor/bin/razor-cli demo "$S/media.razorproj" --with-media 'C:\Razor Smoke\bars.mp4' > /dev/null
printf '{"project": "%s", "remap": [["C:\\\\Razor Smoke", "%s"]], "preset": {}, "range": null, "output": "%s"}\n' "$S/media.razorproj" "$S/media" "$S/out/media.mp4" > "$S/job.json"
line="$(~/razor/bin/razor-cli export "$S/job.json" --dry-run | tail -1)"
echo "$line"
case "$line" in *'"frames":270'*"$S/media/bars.mp4"*) ;; *) echo "SMOKE FAIL: export dry run"; exit 1;; esac
for rn in gpu cpu; do
  line="$(~/razor/bin/razor-cli render-frame "$S/media.razorproj" 7 "$S/media-7-$rn.png" --remap "C:\\Razor Smoke=$S/media" --size 270x480 --renderer $rn | tail -1 || true)"
  echo "$line"
  case "$line" in *'"event":"done"'*"\"renderer\":\"$rn\""*) ;; *) echo "SMOKE FAIL: the $rn renderer should draw the media frame"; exit 1;; esac
  set -- $(printf '%s' "$line" | sed -n 's/.*"center_rgba":\[\([0-9]*\),\([0-9]*\),\([0-9]*\),.*/\1 \2 \3/p')
  [ "${1:-255}" -lt 60 ] && [ "${2:-0}" -gt 150 ] && [ "${3:-255}" -lt 60 ] || { echo "SMOKE FAIL: the $rn media frame's center should be the green bar, got ${1:-?} ${2:-?} ${3:-?}"; exit 1; }
done
line="$(~/razor/bin/razor-cli render-frame "$S/media.razorproj" 7 "$S/media-7-fallback.png" --remap "C:\\Razor Smoke=$S/media" --size 270x480 --renderer fallback | tail -1 || true)"
echo "$line"
case "$line" in *'"kind":"unsupported"'*) ;; *) echo "SMOKE FAIL: media frame should be refused by the fallback"; exit 1;; esac
line="$(~/razor/bin/razor-cli render-frame "$S/media.razorproj" 7 "$S/media-7.png" --remap "C:\\Razor Smoke=$S/nowhere" | tail -1 || true)"
echo "$line"
case "$line" in *'"kind":"missing_media"'*) ;; *) echo "SMOKE FAIL: missing media should stop render-frame"; exit 1;; esac
echo "== smoke test passed"
echo "== installed razor-cli $(cat ~/razor/bin/razor-cli.version)"
REMOTE

r "rm -f ~/razor/deploy/exit; cd ~/razor/deploy && { setsid nohup bash remote.sh $mode $test $RUST_VERSION $JOBS '$REV' > remote.log 2>&1 < /dev/null & echo \$! > pid; }"
echo "--- running on the helper (Ctrl+C here doesn't stop it; bash helper/deploy.sh --attach to watch again)"
stream
echo "===== $(date '+%Y-%m-%d %H:%M:%S') remote exit ${RC:-?}"
[ "${RC:-1}" = 0 ]
