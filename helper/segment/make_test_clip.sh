#!/bin/bash
# Test footage for the AI masks: a red disk moving over a busy test pattern, plus its exact
# mask (white disk on black, FFV1 gray) so object tracking can be scored by IoU.
#   make_test_clip.sh <out dir> [seconds] [size]      e.g. make_test_clip.sh ~/razor/segment/test 10 1920x1080
# The disk's top-left follows x = 200 + 120 t, y = 500 + 250 sin(1.2 t) at 1080p (scaled for
# other sizes), 300 px across at 1080p.
set -euo pipefail
OUT="${1:?out dir}"; SECS="${2:-10}"; SIZE="${3:-1920x1080}"
W="${SIZE%x*}"; H="${SIZE#*x}"
K=$(python3 -c "print($H/1080)")
D=$(python3 -c "print(int(round(300*$K/2))*2)")
R=$((D / 2))
mkdir -p "$OUT"
DISK="color=c=0xE03020:s=${D}x${D}:r=30:d=$SECS,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='if(lt(hypot(X-$R,Y-$R),$R),255,0)'"
WHITE="color=c=white:s=${D}x${D}:r=30:d=$SECS,format=rgba,geq=r='255':g='255':b='255':a='if(lt(hypot(X-$R,Y-$R),$R),255,0)'"
POS="x='(200+120*t)*$K':y='(500+250*sin(1.2*t))*$K'"
ffmpeg -v error -y -f lavfi -i "testsrc2=s=${W}x${H}:r=30:d=$SECS" -f lavfi -i "$DISK" \
  -filter_complex "[0][1]overlay=$POS:format=auto,format=yuv420p" -c:v libx264 -preset veryfast -crf 18 -g 30 "$OUT/Moving Disk.mp4"
ffmpeg -v error -y -f lavfi -i "color=c=black:s=${W}x${H}:r=30:d=$SECS" -f lavfi -i "$WHITE" \
  -filter_complex "[0][1]overlay=$POS:format=auto,format=gray" -c:v ffv1 "$OUT/Moving Disk Mask.mkv"
echo "made $OUT/Moving Disk.mp4 and its mask"
