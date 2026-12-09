#!/bin/bash
# Generates the synthetic clips razor-search's real-run test searches (distinct content per clip,
# long GOPs so the keyframe pass has to fill gaps with seeks). Runs on the helper:
#   bash make_test_clips.sh <out dir>
set -euo pipefail
OUT="${1:-$HOME/razor/vsearch/testclips}"
mkdir -p "$OUT"
cd "$OUT"
F=/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf
X=(-c:v libx264 -preset veryfast -crf 23 -pix_fmt yuv420p -an)
Q=(-y -loglevel error)

ffmpeg "${Q[@]}" -f lavfi -i color=c=red:s=640x360:r=30:d=8 "${X[@]}" "Solid Red.mp4"

ffmpeg "${Q[@]}" -f lavfi -i color=c=black:s=640x360:r=30:d=8 \
  -vf "drawtext=fontfile=$F:text=HOCKEY:fontsize=120:fontcolor=white:x=(w-tw)/2:y=(h-th)/2" "${X[@]}" "Hockey Card.mp4"

ffmpeg "${Q[@]}" -f lavfi -i color=c=0x1040c0:s=640x360:r=30:d=8 \
  -vf "geq=r='if(lt(hypot(X-320\,Y-180)\,110)\,255\,16)':g='if(lt(hypot(X-320\,Y-180)\,110)\,220\,64)':b='if(lt(hypot(X-320\,Y-180)\,110)\,0\,192)'" \
  "${X[@]}" "Yellow Circle.mp4"

# Three shots: green (0-4 s), the word GOAL (4-8 s), a white square on black (8-12 s).
ffmpeg "${Q[@]}" -f lavfi -i color=c=green:s=640x360:r=30:d=4 -f lavfi -i color=c=white:s=640x360:r=30:d=4 \
  -f lavfi -i color=c=black:s=640x360:r=30:d=4 \
  -filter_complex "[1:v]drawtext=fontfile=$F:text=GOAL:fontsize=150:fontcolor=red:x=(w-tw)/2:y=(h-th)/2[g];[2:v]drawbox=x=220:y=100:w=200:h=160:color=white:t=fill[b];[0:v][g][b]concat=n=3:v=1:a=0" \
  "${X[@]}" "Three Shots.mp4"

ls -la
