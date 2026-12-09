#!/usr/bin/env bash
# Test clips for the UI benchmark (RAZOR_SHOT_PERF, see crates/razor-app/src/wire/perf.rs).
# Writes 20 short H.264 + AAC clips (640x360, 25 fps, 6 s) with different test patterns and
# tones. Tiny and quick, but on Baron's PC run it on the render helper anyway.
#
#   bash crates/razor-app/bench/make-clips.sh <folder> [count]
set -euo pipefail
out="${1:?usage: make-clips.sh <folder> [count]}"
count="${2:-20}"
mkdir -p "$out"
patterns=(testsrc2 smptebars rgbtestsrc testsrc smptehdbars)
for i in $(seq 1 "$count"); do
  f="$out/clip$(printf %02d "$i").mp4"
  [ -s "$f" ] && continue
  p="${patterns[$(( (i - 1) % ${#patterns[@]} ))]}"
  hz=$(( 220 + i * 37 ))
  ffmpeg -hide_banner -loglevel error -y \
    -f lavfi -i "$p=size=640x360:rate=25:duration=6" \
    -f lavfi -i "sine=frequency=$hz:sample_rate=48000:duration=6" \
    -vf "hue=h=$(( i * 18 ))" -c:v libx264 -preset veryfast -pix_fmt yuv420p -g 25 \
    -c:a aac -b:a 96k -shortest "$f"
done
echo "clips in $out: $(ls "$out" | wc -l)"
