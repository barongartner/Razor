#!/bin/bash
# Makes the razor-manage test clips on the render helper: testsrc2 pictures with the frame
# number burned in the middle, beeping sine audio, a still and an audio-only file. Run from the
# main PC (Git Bash), it waits for the helper lock and copies the clips back:
#   bash crates/razor-manage/tests/gen_media.sh
set -e
OUT='/f/Space/Razor/TestMedia/manage'
KEY="$HOME/.ssh/render_helper"
H=baron@10.0.0.9
mkdir -p "$OUT"
ssh -i "$KEY" -o BatchMode=yes "$H" 'bash -s' <<'EOF'
set -e
mkdir -p ~/razor-manage/gen && cd ~/razor-manage/gen
F=/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf
DT="drawtext=fontfile=$F:text=%{n}:fontsize=110:fontcolor=white:box=1:boxcolor=black@0.85:boxborderw=12:x=(w-tw)/2:y=(h-th)/2"
cat > gen.sh <<GEN
set -e
ffmpeg -hide_banner -loglevel error -y -f lavfi -i testsrc2=s=640x360:r=30:d=20 -f lavfi -i sine=f=440:b=4:d=20:r=48000 -vf "$DT" -c:v libx264 -preset veryfast -x264-params keyint=30:min-keyint=30:scenecut=0:bframes=3 -pix_fmt yuv420p -c:a aac -b:a 128k -ac 2 "Count H264.mp4"
ffmpeg -hide_banner -loglevel error -y -f lavfi -i testsrc2=s=640x360:r=30:d=12 -f lavfi -i sine=f=660:b=4:d=12:r=48000 -vf "$DT" -c:v libx265 -preset veryfast -x265-params keyint=15:min-keyint=15:scenecut=0:bframes=4:open-gop=1:log-level=error -pix_fmt yuv420p -tag:v hvc1 -c:a aac -b:a 128k -ac 2 hevc_tmp.mov
ffmpeg -hide_banner -loglevel error -y -display_rotation:v:0 90 -i hevc_tmp.mov -c copy "Count HEVC.mov"
rm -f hevc_tmp.mov
ffmpeg -hide_banner -loglevel error -y -f lavfi -i testsrc2=s=640x360:r=25:d=16 -f lavfi -i sine=f=330:b=4:d=16:r=48000 -f lavfi -i sine=f=880:b=2:d=16:r=48000 -vf "$DT" -map 0:v -map 1:a -map 2:a -c:v libx264 -preset veryfast -x264-params keyint=25:min-keyint=25:scenecut=0:bframes=3:open-gop=1:b-pyramid=normal -pix_fmt yuv420p -c:a aac -b:a 128k -ac:a:0 2 -ac:a:1 1 "Count 25 Open GOP.mp4"
ffmpeg -hide_banner -loglevel error -y -f lavfi -i testsrc2=s=640x360:r=24:d=8 -f lavfi -i sine=f=550:b=4:d=8:r=48000 -vf "$DT" -c:v prores_ks -profile:v 0 -c:a pcm_s16le "Count ProRes.mov"
ffmpeg -hide_banner -loglevel error -y -f lavfi -i "sine=f=220:b=6:d=30:r=48000" -c:a aac -b:a 160k Tune.m4a
ffmpeg -hide_banner -loglevel error -y -f lavfi -i testsrc2=s=640x360:r=30:d=1 -frames:v 1 Still.png
GEN
flock ~/razor-helper.lock nice -n 5 bash gen.sh
ls -la
EOF
for f in "Count H264.mp4" "Count HEVC.mov" "Count 25 Open GOP.mp4" "Count ProRes.mov" "Tune.m4a" "Still.png"; do
  ssh -i "$KEY" -o BatchMode=yes "$H" "cat ~/razor-manage/gen/'$f'" > "$OUT/$f"
done
ls -la "$OUT"
