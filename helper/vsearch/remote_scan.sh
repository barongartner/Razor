#!/bin/bash
# Takes the shared helper lock, then receives one media file on stdin (exactly SIZE bytes),
# decodes sample frames, writes the JPEG stream to stdout (showinfo lines on stderr), and always
# deletes the file again. Used by razor-search when filling gaps there is cheaper than on the PC.
#
#   remote_scan.sh SIZE EXT SPACING PX Q KEYFRAMES_ONLY [LOCK_WAIT]
set -u
SIZE=$1 EXT=$2 SPACING=$3 PX=$4 Q=$5 KEY=$6 WAIT=${7:-3600}
for n in "$SIZE" "$PX" "$Q" "$KEY" "$WAIT"; do
  case "$n" in '' | *[!0-9]*) echo "bad number: $n" >&2; exit 2 ;; esac
done
case "$SPACING" in '' | *[!0-9.]*) echo "bad spacing: $SPACING" >&2; exit 2 ;; esac
case "$EXT" in '' | *[!A-Za-z0-9]*) EXT=bin ;; esac

# Queue for the shared lock before taking the file, so a waiting job doesn't sit on RAM. The
# PC's upload just blocks on the pipe meanwhile.
exec 9>>"$HOME/razor-helper.lock"
if ! flock -w "$WAIT" 9; then
  echo "helper lock still busy after $WAIT s" >&2
  exit 75
fi

# Small files go to the RAM disk when there is room; big ones to the stick (33 MB/s writes).
AVAIL=$(awk '/MemAvailable/ {print int($2/1024)}' /proc/meminfo)
if [ "$SIZE" -lt 400000000 ] && [ "$AVAIL" -gt $((SIZE / 1048576 + 1400)) ]; then
  D=/dev/shm
else
  D="$HOME/razor/vsearch/tmp"
fi
mkdir -p "$D"
F="$D/vsearch-scan-$$.$EXT"
trap 'rm -f "$F"' EXIT
trap 'exit 1' HUP INT TERM PIPE

head -c "$SIZE" > "$F"
GOT=$(stat -c %s "$F")
if [ "$GOT" != "$SIZE" ]; then
  echo "got $GOT of $SIZE bytes" >&2
  exit 3
fi

PRE=()
[ "$KEY" = 1 ] && PRE=(-skip_frame nokey)
VF="select='isnan(prev_selected_t)+gte(t-prev_selected_t\,$SPACING)',scale='if(gt(iw,ih),$PX,-2)':'if(gt(iw,ih),-2,$PX)':flags=bilinear,showinfo"
ffmpeg -hide_banner -nostdin -loglevel info -threads 4 "${PRE[@]}" -i "$F" -an -sn -dn -map 0:v:0 -vf "$VF" \
  -fps_mode passthrough -f image2pipe -c:v mjpeg -q:v "$Q" -pix_fmt yuvj420p pipe:1
