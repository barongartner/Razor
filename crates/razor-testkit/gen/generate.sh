#!/bin/bash
# Builds Razor's synthetic test media library. Runs on the render helper (Debian 13, ffmpeg 7.1)
# from ~/razor/testkit, which holds this script, talking-head.txt, event.txt and the SAPI speech
# folders work/talk and work/event (made on Windows by speech.ps1):
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File speech.ps1 -Script talking-head.txt -OutDir <work>\talk -Voice "Microsoft David Desktop"
#   powershell -NoProfile -ExecutionPolicy Bypass -File speech.ps1 -Script event.txt -OutDir <work>\event -Voice "Microsoft Zira Desktop"
#   (copy this folder and <work> to ~/razor/testkit on the helper)
#   cd ~/razor/testkit && flock ~/razor-helper.lock bash generate.sh
#   (copy ~/razor/testkit/Library back to F:\Space\Razor\TestMedia\Library)
#
# Writes Library/ next to itself. Every output is skipped when it already exists, so a rerun
# only makes what's missing (delete a file to remake it). Ground truth for each clip (word
# timings, silences, beats, cuts, camera shake, multicam offsets) goes in Library/truth.
#
# Two stills ffmpeg can't write are finished on Windows with Pillow and pillow-heif from
# Library/stills/src/Photo Upright 3024x4032.png, then src/ is deleted:
#   Photo 12MP.heic: the source resized to 4032x5376, rows 1176 to 4200 kept (4032x3024),
#     pillow_heif.from_pillow(img).save(path, quality=80).
#   Photo EXIF Rotated.jpg: the source turned 90 degrees counter-clockwise
#     (Image.Transpose.ROTATE_90, so stored 4032x3024), saved at quality 90 with EXIF
#     Orientation 6, Make "Apple", Model "iPhone 17". It shows upright as 3024x4032.
#
# Last step, on Windows: cargo run -p razor-testkit --bin testkit-manifest (through
# lowcargo.sh) checks every file against src/spec.rs and writes the manifests.
set -euo pipefail
cd "$(dirname "$0")"

L=Library
TMP=tmp
mkdir -p "$L/video" "$L/audio" "$L/stills/src" "$L/multicam" "$L/truth" "$TMP"
SANS=/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf
MONO=/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf

ff() { nice -n 10 ffmpeg -hide_banner -loglevel error -nostdin -y "$@"; }
need() {
    if [ -s "$1" ]; then echo "have  $1"; return 1; fi
    echo "make  $1"
    return 0
}
# Label plus frame number and time, top left. $1 label (no colons), $2 font size.
burn() {
    local s=${2:-48}
    echo "drawtext=fontfile=$MONO:fontsize=$s:fontcolor=white:box=1:boxcolor=black@0.65:boxborderw=12:x=40:y=40:text='$1',drawtext=fontfile=$MONO:fontsize=$s:fontcolor=yellow:box=1:boxcolor=black@0.65:boxborderw=12:x=40:y=40+$s*1.7:text='F %{frame_num}  %{pts\:hms}'"
}
APPLE=(-movflags +use_metadata_tags
    -metadata com.apple.quicktime.make=Apple
    -metadata "com.apple.quicktime.model=iPhone 17"
    -metadata com.apple.quicktime.software=27.3
    -metadata creation_time=2026-11-20T02:15:00.000000Z
    -metadata com.apple.quicktime.creationdate=2026-11-19T19:15:00-0600
    -metadata "com.apple.quicktime.location.ISO6709=+51.0447-114.0719+1045.000/")

# ---------------------------------------------------------------------------------------------
# Speech: join the SAPI phrases with the script's pauses, and write the truth (word timings from
# SAPI, silences measured from the joined audio, filler words).
speech() { # $1 script, $2 phrase dir, $3 out wav, $4 transcript json, $5 truth json, $6 voice
python3 - "$@" <<'PYEOF'
import array, json, math, sys, wave
script, pdir, out_wav, transcript_path, truth_path, voice = sys.argv[1:7]
SR = 48000
items = []
for line in open(script, encoding="utf-8"):
    s = line.strip()
    if not s or s.startswith("#"):
        continue
    if s.startswith("[pause"):
        items.append(("pause", float(s[6:-1])))
    else:
        items.append(("say", s))
phrases = json.load(open(f"{pdir}/words.json", encoding="utf-8-sig"))
pcm = array.array("h")
segments, pauses, phrase_spans = [], [], []
WIN = SR // 100      # 10 ms envelope
THRESH = 328         # -40 dBFS on 16-bit
def envelope(a):
    out = []
    for i in range(0, len(a), WIN):
        seg = a[i:i + WIN]
        out.append(math.sqrt(sum(x * x for x in seg) / max(1, len(seg))) > THRESH)
    return out
pi = 0
for kind, val in items:
    if kind == "pause":
        start = len(pcm) / SR
        pcm.extend([0] * round(val * SR))
        pauses.append({"after_phrase": pi, "start": round(start, 4), "seconds": val})
        continue
    ph = phrases[pi]
    assert ph["text"] == val, (ph["text"], val)
    w = wave.open(f"{pdir}/phrase{pi + 1}.wav")
    assert w.getframerate() == SR and w.getsampwidth() == 2 and w.getnchannels() == 1
    a = array.array("h", w.readframes(w.getnframes()))
    off = len(pcm) / SR
    env = envelope(a)
    on = [i for i, v in enumerate(env) if v]
    sp_start, sp_end = on[0] / 100, (on[-1] + 1) / 100
    words = []
    ws = ph["words"]
    for k, wd in enumerate(ws):
        st = wd["ms"] / 1000
        nxt = ws[k + 1]["ms"] / 1000 if k + 1 < len(ws) else sp_end
        # End: the last moment of sound before the next word starts (pauses at commas stay gaps).
        en = st
        for i in range(int(st * 100), min(len(env), int(nxt * 100))):
            if env[i]:
                en = (i + 1) / 100
        en = max(en, min(nxt, st + 0.08))
        # Whisper keeps punctuation on the word ("back."); do the same.
        p, n = wd["pos"], wd["len"]
        txt = val[p:p + n]
        j = p + n
        while j < len(val) and val[j] in ".,!?;:":
            txt += val[j]
            j += 1
        words.append({"start": round(off + st, 3), "end": round(off + en, 3), "text": txt, "prob": 1.0})
    segments.append({"start": words[0]["start"], "end": round(off + sp_end, 3), "text": " " + val,
                     "no_speech_prob": 0.0, "avg_logprob": 0.0, "words": words})
    phrase_spans.append({"phrase": pi + 1, "text": val, "start": round(off + sp_start, 3), "end": round(off + sp_end, 3)})
    pcm.extend(a)
    pi += 1
dur = len(pcm) / SR
with wave.open(out_wav, "wb") as o:
    o.setnchannels(1); o.setsampwidth(2); o.setframerate(SR); o.writeframes(pcm.tobytes())
# Silences measured from the joined audio: runs of 10 ms windows under -40 dBFS, 300 ms or longer.
env = envelope(pcm)
sil, run = [], None
for i, v in enumerate(env + [True]):
    if not v and run is None:
        run = i
    elif v and run is not None:
        if (i - run) >= 30:
            sil.append({"start": run / 100, "end": min(i / 100, round(dur, 3)), "seconds": round(min(i / 100, dur) - run / 100, 3)})
        run = None
fillers = [w for s in segments for w in s["words"] if w["text"].strip(".,!?").lower() in ("um", "uh")]
transcript = {"version": 1, "model": "sapi-truth", "language": "en", "language_prob": 1.0,
              "duration": round(dur, 3), "segments": segments, "elapsed": 0.0}
json.dump(transcript, open(transcript_path, "w"), indent=1)
truth = {"voice": voice, "sample_rate": SR, "duration": round(dur, 3),
         "note": "Word starts come from SAPI SpeakProgress (corrected for its 16 kHz position bug), ends from the audio envelope; expect +-50 ms. Silences: under -40 dBFS for 300 ms or more.",
         "phrases": phrase_spans, "pauses_designed": pauses,
         "silences": sil, "silences_over_1s": [s for s in sil if s["seconds"] >= 1.0],
         "fillers": [{"text": f["text"], "start": f["start"], "end": f["end"]} for f in fillers],
         "word_count": sum(len(s["words"]) for s in segments)}
json.dump(truth, open(truth_path, "w"), indent=1)
print(f"speech {out_wav}: {dur:.2f} s, {truth['word_count']} words, {len(fillers)} fillers, {len(sil)} silences")
PYEOF
}

if need "$L/audio/Talking Head Voice.wav"; then
    speech talking-head.txt work/talk "$L/audio/Talking Head Voice.wav" \
        "$L/truth/Talking Head.transcript.json" "$L/truth/Talking Head.truth.json" "Microsoft David Desktop"
fi
TALK="$L/audio/Talking Head Voice.wav"
TALK_DUR=$(python3 -c "import json; print(json.load(open('$L/truth/Talking Head.truth.json'))['duration'])")

# The event audio and its truth only get (re)made while some multicam angle is still missing,
# so a rerun never wipes the angle list out of the truth file.
MULTICAM_TODO=0
for c in "Cam A Wide" "Cam B Left Close" "Cam C Right Close" "Cam D Phone Vertical"; do
    [ -s "$L/multicam/$c.mp4" ] || MULTICAM_TODO=1
done
if [ $MULTICAM_TODO = 1 ] && need "$TMP/event_voice.wav"; then
    speech event.txt work/event "$TMP/event_voice.wav" \
        "$L/truth/Multicam Event.transcript.json" "$TMP/event_speech.json" "Microsoft Zira Desktop"
fi

# ---------------------------------------------------------------------------------------------
# Multicam event audio: Zira's commentary, a crowd bed, three claps (also flashed on screen) and
# a horn. Shared by all four angles.
if [ $MULTICAM_TODO = 1 ] && need "$TMP/event_audio.wav"; then
python3 - "$TMP/event_voice.wav" "$TMP/event_audio.wav" "$TMP/event_speech.json" "$L/truth/Multicam Event.truth.json" <<'PYEOF'
import array, json, math, random, sys, wave
src, out, speech_json, truth_path = sys.argv[1:5]
SR = 48000
w = wave.open(src)
voice = array.array("h", w.readframes(w.getnframes()))
n = len(voice)
dur = n / SR
rnd = random.Random(7)
mix = [v / 32768 * 0.9 for v in voice]
# Crowd: one-pole lowpassed noise with a slow swell, about -32 dBFS RMS.
y = 0.0
for i in range(n):
    y += 0.08 * (rnd.uniform(-1, 1) - y)
    t = i / SR
    mix[i] += y * 0.25 * (0.7 + 0.3 * math.sin(2 * math.pi * t / 9.0))
claps = [2.0, 13.7, 27.35]
for c in claps:
    i0 = round(c * SR)
    for j in range(int(0.06 * SR)):
        if i0 + j < n:
            mix[i0 + j] += rnd.uniform(-1, 1) * 0.85 * math.exp(-j / SR * 60)
horn = 20.4
for j in range(int(0.8 * SR)):
    i = round(horn * SR) + j
    if i < n:
        t = j / SR
        env = min(1.0, t / 0.02, (0.8 - t) / 0.05)
        mix[i] += 0.18 * env * (math.copysign(1, math.sin(2 * math.pi * 311 * t)) + math.copysign(1, math.sin(2 * math.pi * 392 * t)))
peak = max(abs(v) for v in mix)
k = min(1.0, 0.95 / peak)
pcm = array.array("h", (int(max(-32767, min(32767, v * k * 32767))) for v in mix))
with wave.open(out, "wb") as o:
    o.setnchannels(1); o.setsampwidth(2); o.setframerate(SR); o.writeframes(pcm.tobytes())
sp = json.load(open(speech_json))
truth = {"duration": round(dur, 3), "sample_rate": SR, "claps": claps, "horn": {"start": horn, "seconds": 0.8},
         "note": "Event time. Every angle is a crop of one 2560x1440 event render; angle time = event time - event_start. In razor_core::Angle terms offset = -event_start. Claps are also white flashes on screen (3 frames).",
         "speech": sp, "angles": []}
json.dump(truth, open(truth_path, "w"), indent=1)
print(f"event audio {dur:.2f} s")
PYEOF
fi

# ---------------------------------------------------------------------------------------------
# Music with a steady beat at a known tempo (truth: every beat time).
music() { # $1 bpm, $2 first beat, $3 beats, $4 out wav (24-bit), $5 truth json, $6 seed
python3 - "$@" <<'PYEOF'
import array, json, math, random, sys, wave
bpm, first, beats = float(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
out, truth_path, seed = sys.argv[4], sys.argv[5], int(sys.argv[6])
SR = 48000
P = 60.0 / bpm
end = first + beats * P
n = int((end + 1.5) * SR)
L = [0.0] * n
R = [0.0] * n
rnd = random.Random(seed)
prog = (55.0, 43.65, 65.41, 49.0) if seed == 1 else (61.74, 49.0, 73.42, 55.0)
def add(i0, j, l, r):
    i = i0 + j
    if 0 <= i < n:
        L[i] += l
        R[i] += r
for k in range(beats):
    i0 = round((first + k * P) * SR)
    for j in range(int(0.35 * SR)):            # kick on every beat
        m = j / SR
        v = 0.75 * math.exp(-m * 12) * math.sin(2 * math.pi * (50 * m + 2.5 * (1 - math.exp(-40 * m))))
        add(i0, j, v, v)
    if k % 2 == 1:                             # snare on 2 and 4
        for j in range(int(0.22 * SR)):
            m = j / SR
            v = math.exp(-m * 22) * (0.28 * rnd.uniform(-1, 1) + 0.12 * math.sin(2 * math.pi * 185 * m))
            add(i0, j, v, v)
    for h in (0, 1):                           # hats on eighths, a little to the right
        ih = i0 + round(h * P / 2 * SR)
        for j in range(int(0.05 * SR)):
            v = rnd.uniform(-1, 1) * 0.09 * math.exp(-j / SR * 90)
            add(ih, j, v * 0.7, v)
i_first, i_end = round(first * SR), round(end * SR)
for i in range(i_first, i_end):                # bass and pad, one chord per bar
    t = i / SR
    b = t - first
    f = prog[int(b / (4 * P)) % 4]
    pump = 0.55 + 0.45 * (1 - math.exp(-(b % P) * 6))
    bass = 0.22 * math.sin(2 * math.pi * f * t) * pump
    pad = 0.045 * (math.sin(2 * math.pi * f * 4 * t) + math.sin(2 * math.pi * f * 6 * t + 0.5))
    L[i] += bass + pad
    R[i] += bass + pad * 0.8
peak = max(max(abs(v) for v in L), max(abs(v) for v in R))
k = 0.891 / peak                               # -1 dBFS peak
pcm = array.array("i")
for a, b in zip(L, R):
    pcm.append(int(a * k * 8388607))
    pcm.append(int(b * k * 8388607))
raw = bytearray()
for v in pcm:
    raw += (v & 0xFFFFFF).to_bytes(3, "little")
with wave.open(out, "wb") as o:
    o.setnchannels(2); o.setsampwidth(3); o.setframerate(SR); o.writeframes(bytes(raw))
times = [round(first + k * P, 6) for k in range(beats)]
json.dump({"bpm": bpm, "first_beat": first, "beat_seconds": P, "beats": beats, "bars": beats // 4,
           "beats_per_bar": 4, "downbeats": times[::4], "beat_times": times, "music_ends": round(end, 6),
           "duration": round(n / SR, 6),
           "instruments": "kick every beat, snare on 2 and 4, hats on eighths, bass and pad change every bar"},
          open(truth_path, "w"), indent=1)
print(f"music {out}: {n / SR:.2f} s at {bpm} BPM")
PYEOF
}
if need "$L/audio/Music 120 BPM.wav"; then
    music 120 0.5 64 "$L/audio/Music 120 BPM.wav" "$L/truth/Music 120 BPM.beats.json" 1
fi
if [ ! -s "$L/audio/Music 128 BPM.m4a" ] && need "$TMP/music128.wav"; then
    music 128 0.25 64 "$TMP/music128.wav" "$L/truth/Music 128 BPM.beats.json" 2
fi
MUSIC="$L/audio/Music 120 BPM.wav"
if need "$L/audio/Music 120 BPM.mp3"; then
    ff -i "$MUSIC" -c:a libmp3lame -b:a 192k -ar 44100 "$L/audio/Music 120 BPM.mp3"
fi
if need "$L/audio/Music 120 BPM.flac"; then
    ff -i "$MUSIC" -c:a flac -sample_fmt s32 "$L/audio/Music 120 BPM.flac"
fi
if need "$L/audio/Music 128 BPM.m4a"; then
    ff -i "$TMP/music128.wav" -c:a aac -b:a 256k "$L/audio/Music 128 BPM.m4a"
fi

# Reference tones, 48 kHz 24-bit stereo:
#  0-2 s 1 kHz -20 dBFS both, 2-3 s digital silence, 3-5 s 440 Hz left only -12 dBFS,
#  5-7 s 880 Hz right only -12 dBFS, 7-10 s white noise peak -20 dBFS, 10-12 s 1 kHz -6 dBFS.
if need "$L/audio/Reference Tones 48k 24-bit.wav"; then
    ff -f lavfi -i "aevalsrc=exprs='0.1*sin(2*PI*1000*t)*lt(t,2)+0.251189*sin(2*PI*440*t)*gte(t,3)*lt(t,5)+0.1*(2*random(0)-1)*gte(t,7)*lt(t,10)+0.501187*sin(2*PI*1000*t)*gte(t,10)|0.1*sin(2*PI*1000*t)*lt(t,2)+0.251189*sin(2*PI*880*t)*gte(t,5)*lt(t,7)+0.1*(2*random(1)-1)*gte(t,7)*lt(t,10)+0.501187*sin(2*PI*1000*t)*gte(t,10)':s=48000:d=12:c=stereo" \
        -c:a pcm_s24le "$L/audio/Reference Tones 48k 24-bit.wav"
fi
# 5.1: one tone per channel so channel order can be checked (FL 300, FR 400, FC 500, LFE 60,
# SL 700, SR 800 Hz, all -20 dBFS).
if need "$L/audio/Surround 5.1.m4a"; then
    ff -f lavfi -i "aevalsrc=exprs='0.1*sin(2*PI*300*t)|0.1*sin(2*PI*400*t)|0.1*sin(2*PI*500*t)|0.1*sin(2*PI*60*t)|0.1*sin(2*PI*700*t)|0.1*sin(2*PI*800*t)':s=48000:d=6:c=5.1(side)" \
        -c:a aac -b:a 384k "$L/audio/Surround 5.1.m4a"
fi

# ---------------------------------------------------------------------------------------------
# iPhone-style HEVC 10-bit 4K vertical, 30 fps, HLG tags, rotation side data -90 (stored
# landscape 3840x2160, shows as 2160x3840 portrait), Apple metadata keys.
if need "$L/video/iPhone HEVC 4K Vertical.mov"; then
    ff -f lavfi -i "testsrc2=s=2160x3840:r=30:d=10" -i "$TALK" -filter_complex \
        "[0:v]drawtext=fontfile=$SANS:fontsize=260:fontcolor=white:box=1:boxcolor=0xD02030@0.9:boxborderw=40:x=(w-tw)/2:y=260:text='TOP',$(burn 'IPHONE HEVC 10BIT 4K VERTICAL' 84),noise=alls=4:allf=t,transpose=cclock,format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=arib-std-b67:colorspace=bt2020nc:range=tv[v]" \
        -map "[v]" -map 1:a -t 10 -c:v libx265 -preset superfast -crf 24 -profile:v main10 -tag:v hvc1 \
        -x265-params "keyint=30:min-keyint=30:bframes=2:log-level=error" \
        -color_primaries bt2020 -color_trc arib-std-b67 -colorspace bt2020nc \
        -c:a aac -b:a 160k -ac 2 -ar 48000 -video_track_timescale 600 "$TMP/hevc_stored.mov"
    ff -display_rotation:v:0 -90 -i "$TMP/hevc_stored.mov" -map 0 -c copy "${APPLE[@]}" "$L/video/iPhone HEVC 4K Vertical.mov"
    rm -f "$TMP/hevc_stored.mov"
fi

# iPhone-style H.264 1080p60 landscape. A/V sync check: a white SYNC box shows for the first
# 0.1 s of every second while a 1 kHz beep plays.
if need "$L/video/iPhone H264 1080p60.mov"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=60:d=8" \
        -f lavfi -i "aevalsrc=exprs='0.3*sin(2*PI*1000*t)*lt(mod(t,1),0.1)':s=48000:d=8:c=stereo" \
        -filter_complex "[0:v]drawbox=x=1480:y=40:w=400:h=300:color=white:t=fill:enable='lt(mod(t,1),0.1)',drawtext=fontfile=$SANS:fontsize=64:fontcolor=black:x=1580:y=160:text='SYNC':enable='lt(mod(t,1),0.1)',$(burn 'IPHONE H264 1080P60')[v]" \
        -map "[v]" -map 1:a -c:v libx264 -preset veryfast -crf 20 -profile:v high -g 60 -bf 0 -pix_fmt yuv420p \
        -color_primaries bt709 -color_trc bt709 -colorspace bt709 \
        -c:a aac -b:a 160k -video_track_timescale 600 "${APPLE[@]}" "$L/video/iPhone H264 1080p60.mov"
fi

# Variable frame rate phone clip, 1080x1920 upright. 0-3 s 60 fps, 3-6 s 30 fps, 6-8 s 20 fps,
# 8-10 s random drops. The burned number is the 60 fps source frame and its time; the real
# timestamps go to truth.
if need "$L/video/Phone VFR.mp4"; then
    ff -f lavfi -i "testsrc2=s=1080x1920:r=60:d=10" -i "$TALK" -filter_complex \
        "[0:v]$(burn 'PHONE VFR' 56),select='if(lt(t,3),1,if(lt(t,6),not(mod(n,2)),if(lt(t,8),not(mod(n,3)),lt(random(0),0.55))))'[v]" \
        -map "[v]" -map 1:a -t 10 -c:v libx264 -preset veryfast -crf 22 -pix_fmt yuv420p -fps_mode vfr \
        -video_track_timescale 600 -c:a aac -b:a 128k -ac 2 "$L/video/Phone VFR.mp4"
    ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 "$L/video/Phone VFR.mp4" | sort -g | python3 -c "
import json, sys
ts = [float(x) for x in sys.stdin.read().split()]
gaps = [round(b - a, 6) for a, b in zip(ts, ts[1:])]
json.dump({'frames': len(ts), 'timestamps': ts, 'min_gap': min(gaps), 'max_gap': max(gaps),
           'sections': [{'from': 0, 'to': 3, 'fps': 60}, {'from': 3, 'to': 6, 'fps': 30}, {'from': 6, 'to': 8, 'fps': 20}, {'from': 8, 'to': 10, 'fps': 'random, about 33'}]},
          open('$L/truth/Phone VFR.timestamps.json', 'w'), indent=1)
print('vfr frames', len(ts))"
fi

# 23.976 fps with a QuickTime timecode track starting 01:00:00:00, burned in big.
if need "$L/video/Film 23.976 TC 01h.mov"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=24000/1001:d=10.01" -f lavfi -i "sine=f=1000:r=48000:d=10.01,volume=0.1" \
        -vf "drawtext=fontfile=$MONO:fontsize=110:fontcolor=white:box=1:boxcolor=black@0.75:boxborderw=16:x=(w-tw)/2:y=h-220:timecode='01\:00\:00\:00':rate=24000/1001,$(burn 'FILM 23.976 TC 01H')" \
        -frames:v 240 -t 10.01 -timecode 01:00:00:00 -c:v libx264 -preset veryfast -crf 20 -g 24 -pix_fmt yuv420p \
        -c:a pcm_s16le "$L/video/Film 23.976 TC 01h.mov"
fi

# 29.97 fps drop-frame timecode from 00:00:58;00, so it crosses the minute where ;00 and ;01
# are skipped (00:00:59;29 is followed by 00:01:00;02).
if need "$L/video/Broadcast 29.97 DF TC.mov"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=30000/1001:d=6.006" -f lavfi -i "sine=f=1000:r=48000:d=6.006,volume=0.1" \
        -vf "drawtext=fontfile=$MONO:fontsize=110:fontcolor=white:box=1:boxcolor=black@0.75:boxborderw=16:x=(w-tw)/2:y=h-220:timecode='00\:00\:58\;00':rate=30000/1001,$(burn 'BROADCAST 29.97 DF')" \
        -frames:v 180 -t 6.006 -timecode "00:00:58;00" -c:v libx264 -preset veryfast -crf 20 -g 30 -pix_fmt yuv420p \
        -c:a pcm_s16le "$L/video/Broadcast 29.97 DF TC.mov"
fi

# ProRes 422 25p with 24-bit PCM and timecode 10:00:00:00.
if need "$L/video/ProRes 422 1080p25.mov"; then
    # drawbox only evaluates x and y once in ffmpeg 7.1, so anything that moves is an overlay.
    ff -f lavfi -i "smptehdbars=s=1920x1080:r=25:d=4[bars];color=white:s=120x120:r=25:d=4[box];[bars][box]overlay=x='mod(t*480,1800)':y=560[out0]" \
        -f lavfi -i "sine=f=1000:r=48000:d=4,volume=0.1" \
        -vf "$(burn 'PRORES 422 25P')" \
        -timecode 10:00:00:00 -c:v prores_ks -profile:v 2 -pix_fmt yuv422p10le -vendor apl0 \
        -c:a pcm_s24le "$L/video/ProRes 422 1080p25.mov"
fi

# DNxHR HQ 24p in MOV, and DNxHR SQ in MXF (what Resolve and Avid hand around).
if need "$L/video/DNxHR HQ 1080p24.mov"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=24:d=4" -f lavfi -i "sine=f=440:r=48000:d=4,volume=0.1" \
        -vf "$(burn 'DNXHR HQ 24P'),format=yuv422p" -c:v dnxhd -profile:v dnxhr_hq \
        -c:a pcm_s24le "$L/video/DNxHR HQ 1080p24.mov"
fi
if need "$L/video/DNxHR SQ 1080p24.mxf"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=24:d=3" -f lavfi -i "sine=f=440:r=48000:d=3,volume=0.1" \
        -vf "$(burn 'DNXHR SQ MXF'),format=yuv422p" -c:v dnxhd -profile:v dnxhr_sq \
        -c:a pcm_s24le -f mxf "$L/video/DNxHR SQ 1080p24.mxf"
fi

# AV1 in MKV and VP9 in WebM, both with Opus.
if need "$L/video/AV1 1080p30.mkv"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=30:d=6" -i "$MUSIC" \
        -vf "$(burn 'AV1 MKV')" -t 6 -c:v libsvtav1 -preset 10 -crf 35 -g 60 -pix_fmt yuv420p \
        -c:a libopus -b:a 128k "$L/video/AV1 1080p30.mkv"
fi
if need "$L/video/VP9 1080p30.webm"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=30:d=6" -i "$MUSIC" \
        -vf "$(burn 'VP9 WEBM')" -t 6 -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -row-mt 1 -b:v 3M -g 60 \
        -pix_fmt yuv420p -c:a libopus -b:a 128k "$L/video/VP9 1080p30.webm"
fi

# ---------------------------------------------------------------------------------------------
# Alpha: a lower third sliding in on a transparent background, a 50% white box, and a corner
# label. ProRes 4444 1080p, PNG in MOV 720p, VP9 with alpha in WebM 720p, plus a PNG still.
ALPHA_SRC="color=c=black@0:s=1920x1080:r=30:d=4,format=rgba[base];color=c=0x1E6BFF:s=1100x170:r=30:d=4,format=rgba[bar];[base][bar]overlay=x='-1100+t*600':y=820:format=rgb,format=rgba,drawbox=x=1400:y=120:w=400:h=400:color=white@0.5:t=fill:replace=1,drawtext=fontfile=$SANS:fontsize=80:fontcolor=white:x='-1060+t*600':y=862:text='MUSTANGS 4  RAZOR 2',drawbox=x=40:y=40:w=520:h=80:color=black@1:t=fill:replace=1,drawtext=fontfile=$MONO:fontsize=48:fontcolor=yellow:x=56:y=56:text='ALPHA F %{frame_num}'[out0]"
if need "$L/video/Alpha ProRes 4444.mov"; then
    ff -f lavfi -i "$ALPHA_SRC" -c:v prores_ks -profile:v 4 -pix_fmt yuva444p10le -alpha_bits 16 -vendor apl0 \
        "$L/video/Alpha ProRes 4444.mov"
fi
if need "$L/video/Alpha PNG 720p.mov"; then
    ff -f lavfi -i "$ALPHA_SRC" -vf "scale=1280:720" -c:v png -pix_fmt rgba "$L/video/Alpha PNG 720p.mov"
fi
if need "$L/video/Alpha VP9 720p.webm"; then
    ff -f lavfi -i "$ALPHA_SRC" -vf "scale=1280:720" -c:v libvpx-vp9 -pix_fmt yuva420p -deadline good -cpu-used 4 \
        -b:v 2M -auto-alt-ref 0 "$L/video/Alpha VP9 720p.webm"
fi
if need "$L/stills/Still Alpha.png"; then
    ff -f lavfi -i "$ALPHA_SRC" -vf "select='eq(n,60)'" -frames:v 1 -pix_fmt rgba "$L/stills/Still Alpha.png"
fi

# ---------------------------------------------------------------------------------------------
# Stills.
if need "$L/stills/Still 4K.png"; then
    ff -f lavfi -i "testsrc2=s=3840x2160:d=1" -vf "drawtext=fontfile=$SANS:fontsize=200:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=30:x=(w-tw)/2:y=(h-th)/2:text='STILL 4K PNG'" \
        -frames:v 1 -pix_fmt rgb24 "$L/stills/Still 4K.png"
fi
if need "$L/stills/Still Vertical 1080x1920.jpg"; then
    ff -f lavfi -i "testsrc=s=1080x1920:d=1" -vf "drawtext=fontfile=$SANS:fontsize=110:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=20:x=(w-tw)/2:y=200:text='TOP JPEG'" \
        -frames:v 1 -q:v 2 -pix_fmt yuvj420p "$L/stills/Still Vertical 1080x1920.jpg"
fi
if need "$L/stills/Still 1080p.webp"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:d=1" -vf "drawtext=fontfile=$SANS:fontsize=120:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=20:x=(w-tw)/2:y=(h-th)/2:text='STILL WEBP'" \
        -frames:v 1 -c:v libwebp -quality 85 "$L/stills/Still 1080p.webp"
fi
if need "$L/stills/Still 1080p.avif"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:d=1" -vf "drawtext=fontfile=$SANS:fontsize=120:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=20:x=(w-tw)/2:y=(h-th)/2:text='STILL AVIF',format=yuv420p" \
        -frames:v 1 -c:v libaom-av1 -still-picture 1 -crf 30 -cpu-used 6 "$L/stills/Still 1080p.avif"
fi
# Phone photo source, upright portrait 3024x4032. Windows turns it into the HEIC and the JPEG
# stored landscape with EXIF orientation 6.
if need "$L/stills/src/Photo Upright 3024x4032.png"; then
    ff -f lavfi -i "gradients=s=3024x4032:c0=0x1d3557:c1=0xe63946:c2=0xf1faee:nb_colors=3:d=1" \
        -vf "noise=alls=8:allf=u,drawtext=fontfile=$SANS:fontsize=300:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=40:x=(w-tw)/2:y=300:text='TOP',drawtext=fontfile=$SANS:fontsize=160:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=30:x=(w-tw)/2:y=(h-th)/2:text='PHOTO 12MP'" \
        -frames:v 1 -pix_fmt rgb24 "$L/stills/src/Photo Upright 3024x4032.png"
fi

# ---------------------------------------------------------------------------------------------
# Talking head: 1080x1920, a slowly moving gradient with the voice's waveform, the voice with
# its pauses and filler words. Truth: transcript (razor-analysis format), silences, fillers.
if need "$L/video/Talking Head.mp4"; then
    ff -f lavfi -i "gradients=s=1080x1920:r=30:c0=0x1d3557:c1=0x457b9d:c2=0xa8dadc:nb_colors=3:speed=0.02:d=$TALK_DUR" -i "$TALK" \
        -filter_complex "[1:a]asplit[a1][a2];[a2]showwaves=s=900x360:mode=cline:rate=30:colors=white:scale=sqrt:draw=full[w];[0:v][w]overlay=x=90:y=1250[bg];[bg]drawtext=fontfile=$SANS:fontsize=72:fontcolor=white:x=(w-tw)/2:y=1700:text='TALKING HEAD',$(burn 'TALKING HEAD' 52),format=yuv420p[v]" \
        -map "[v]" -map "[a1]" -t "$TALK_DUR" -c:v libx264 -preset veryfast -crf 23 -g 60 -pix_fmt yuv420p \
        -c:a aac -b:a 160k -ac 2 "$L/video/Talking Head.mp4"
fi

# ---------------------------------------------------------------------------------------------
# Multicam: one 2560x1440 event render, then four angles cut from it at different start times
# with their own crop, mic coloring and noise.
if [ $MULTICAM_TODO = 1 ]; then
    EV_DUR=$(python3 -c "import json; print(json.load(open('$L/truth/Multicam Event.truth.json'))['duration'])")
    if need "$TMP/event_master.mkv"; then
        CLAPS="between(t,2.0,2.09)+between(t,13.7,13.79)+between(t,27.35,27.44)"
        ff -f lavfi -i "testsrc2=s=2560x1440:r=30:d=$EV_DUR" -vf \
            "drawtext=fontfile=$SANS:fontsize=200:fontcolor=white:alpha=0.8:x=200:y=300:text='NW',drawtext=fontfile=$SANS:fontsize=200:fontcolor=white:alpha=0.8:x=2000:y=300:text='NE',drawtext=fontfile=$SANS:fontsize=200:fontcolor=white:alpha=0.8:x=200:y=1000:text='SW',drawtext=fontfile=$SANS:fontsize=200:fontcolor=white:alpha=0.8:x=2000:y=1000:text='SE',drawtext=fontfile=$MONO:fontsize=96:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=16:x=(w-tw)/2:y=h/2-48:text='EVENT %{pts\:hms}  %{frame_num}',drawtext=fontfile=$MONO:fontsize=72:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=12:x=60:y=820:text='EV %{pts} F%{frame_num}',drawtext=fontfile=$MONO:fontsize=72:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=12:x=1340:y=420:text='EV %{pts} F%{frame_num}',drawtext=fontfile=$MONO:fontsize=72:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=12:x=910:y=1200:text='EV %{pts} F%{frame_num}',drawbox=x=0:y=0:w=iw:h=ih:color=white@0.85:t=fill:enable='$CLAPS'" \
            -c:v libx264 -preset ultrafast -crf 12 -pix_fmt yuv420p "$TMP/event_master.mkv"
    fi
    angle() { # $1 out name, $2 label, $3 start frame, $4 frames, $5 crop+scale, $6 audio chain, $7 noise seed
        local S=$(( $3 * 1600 ))   # 48000 / 30 samples per frame
        ff -i "$TMP/event_master.mkv" -i "$TMP/event_audio.wav" -filter_complex \
            "[0:v]trim=start_frame=$3:end_frame=$(( $3 + $4 )),setpts=PTS-STARTPTS,$5,$(burn "$2" 44),format=yuv420p[v];[1:a]atrim=start_sample=$S:end_sample=$(( S + $4 * 1600 )),asetpts=PTS-STARTPTS,$6[e];anoisesrc=c=pink:a=0.012:seed=$7:r=48000[n];[e][n]amix=inputs=2:normalize=0:duration=first,aformat=channel_layouts=stereo[a]" \
            -map "[v]" -map "[a]" -c:v libx264 -preset veryfast -crf 21 -g 60 -pix_fmt yuv420p -c:a aac -b:a 160k \
            "$L/multicam/$1.mp4"
    }
    EVF=$(python3 -c "print(int($EV_DUR * 30))")
    need "$L/multicam/Cam A Wide.mp4" && angle "Cam A Wide" "CAM A WIDE" 0 "$EVF" "scale=1920:1080" "volume=1.0" 11
    need "$L/multicam/Cam B Left Close.mp4" && angle "Cam B Left Close" "CAM B LEFT" 45 $(( EVF - 45 - 60 )) "crop=1280:720:0:360,scale=1920:1080" "volume=0.63" 12
    need "$L/multicam/Cam C Right Close.mp4" && angle "Cam C Right Close" "CAM C RIGHT" 98 $(( EVF - 98 )) "crop=1280:720:1280:0,scale=1920:1080" "volume=0.4,lowpass=f=3000" 13
    need "$L/multicam/Cam D Phone Vertical.mp4" && angle "Cam D Phone Vertical" "CAM D PHONE" 21 $(( EVF - 21 - 30 )) "crop=810:1440:875:0,scale=1080:1920" "volume=0.8,highpass=f=300" 14
    python3 - "$L/truth/Multicam Event.truth.json" "$EVF" <<'PYEOF'
import json, sys
p, evf = sys.argv[1], int(sys.argv[2])
t = json.load(open(p))
spec = [("Cam A Wide", 0, evf, "full frame", "0 dB"), ("Cam B Left Close", 45, evf - 105, "crop 1280x720 at 0,360", "-4 dB"),
        ("Cam C Right Close", 98, evf - 98, "crop 1280x720 at 1280,0", "-8 dB, lowpass 3 kHz"),
        ("Cam D Phone Vertical", 21, evf - 51, "crop 810x1440 at 875,0, 1080x1920", "-2 dB, highpass 300 Hz")]
t["angles"] = [{"file": f"multicam/{n}.mp4", "event_start_frame": s, "event_start": round(s / 30, 6),
                "offset": -round(s / 30, 6), "frames": fr, "duration": round(fr / 30, 6), "crop": c, "audio": a,
                "claps_in_angle_time": [round(c2 - s / 30, 6) for c2 in t["claps"] if 0 <= c2 - s / 30 < fr / 30]}
               for n, s, fr, c, a in spec]
json.dump(t, open(p, "w"), indent=1)
print("multicam truth written")
PYEOF
    rm -f "$TMP/event_master.mkv"
fi

# ---------------------------------------------------------------------------------------------
# Green screen: a person-shaped subject (head, neck, shoulders, red shirt) walks across pure
# green, bobbing. The exact matte (white = subject, plus the label box) is a lossless FFV1 file.
if need "$L/video/Green Screen.mp4"; then
    ff -f lavfi -i "color=c=black:s=600x1000:d=1,format=rgba,geq=r='if(gt(Y,420),180,232)':g='if(gt(Y,420),30,182)':b='if(gt(Y,420),42,140)':a='255*max(max(lte(pow((X-300)/130,2)+pow((Y-200)/160,2),1),between(X,255,345)*between(Y,330,430)),lte(pow((X-300)/250,2)+pow((Y-1000)/560,2),1))',format=gbrap,gblur=sigma=1.5:planes=8,format=rgba,drawtext=fontfile=$SANS:fontsize=220:fontcolor=white:x=(w-tw)/2:y=640:text='4'" \
        -frames:v 1 "$TMP/subject.png"
    MOVE="x='-600+t*420':y='80+25*sin(2*PI*t)'"
    ff -f lavfi -i "color=c=0x00FF00:s=1920x1080:r=30:d=6" -loop 1 -i "$TMP/subject.png" -filter_complex \
        "[0:v]format=rgba[bg];[bg][1:v]overlay=$MOVE:format=rgb:eof_action=pass,drawbox=x=20:y=20:w=440:h=76:color=black:t=fill,drawtext=fontfile=$MONO:fontsize=44:fontcolor=yellow:x=36:y=36:text='GREEN F %{frame_num}',format=yuv420p[v]" \
        -map "[v]" -t 6 -c:v libx264 -preset veryfast -crf 16 -g 30 -pix_fmt yuv420p "$L/video/Green Screen.mp4"
    ff -f lavfi -i "color=c=black:s=1920x1080:r=30:d=6" -loop 1 -i "$TMP/subject.png" -filter_complex \
        "[1:v]alphaextract,format=rgba[m];[0:v]format=rgba[bg];[bg][m]overlay=$MOVE:format=rgb:eof_action=pass,drawbox=x=20:y=20:w=440:h=76:color=white:t=fill,format=gray[v]" \
        -map "[v]" -t 6 -c:v ffv1 -pix_fmt gray "$L/video/Green Screen Matte.mkv"
    rm -f "$TMP/subject.png"
fi

# ---------------------------------------------------------------------------------------------
# Shaky handheld: a detailed still with a slow pan right plus layered-sine jitter and a small
# rotation. The frame number is painted into the scene so it shakes with it. Truth: the exact
# crop position and rotation of every frame.
if need "$L/video/Shaky Handheld.mp4"; then
    ff -f lavfi -i "mandelbrot=s=2880x1620:maxiter=512:start_scale=0.4" \
        -vf "drawgrid=w=240:h=240:t=2:c=white@0.35,drawtext=fontfile=$SANS:fontsize=90:fontcolor=white:box=1:boxcolor=black@0.5:x=400:y=360:text='SHAKY HANDHELD',drawtext=fontfile=$SANS:fontsize=70:fontcolor=yellow:x=1900:y=1180:text='MARKER B',drawtext=fontfile=$SANS:fontsize=70:fontcolor=cyan:x=700:y=1150:text='MARKER A'" \
        -frames:v 1 -pix_fmt rgb24 "$TMP/shake_still.png"
    SX='300+50*t+40*sin(2*PI*1.7*t+0.3)+22*sin(2*PI*4.3*t+1.1)+9*sin(2*PI*9.1*t+2.0)'
    SY='270+30*sin(2*PI*2.1*t+0.7)+18*sin(2*PI*5.3*t+2.3)+7*sin(2*PI*11.3*t+0.4)'
    ROT='0.8*sin(2*PI*1.3*t)+0.4*sin(2*PI*3.7*t+1)'
    ff -loop 1 -framerate 30 -t 8 -i "$TMP/shake_still.png" \
        -vf "format=rgb24,drawtext=fontfile=$MONO:fontsize=64:fontcolor=white:box=1:boxcolor=black@0.6:boxborderw=10:x=1240:y=770:text='F %{frame_num}',rotate=a='($ROT)*PI/180':c=black,crop=w=1920:h=1080:x='floor($SX+0.5)':y='floor($SY+0.5)':exact=1,format=yuv420p" \
        -c:v libx264 -preset veryfast -crf 18 -g 60 -pix_fmt yuv420p "$L/video/Shaky Handheld.mp4"
    python3 - "$L/truth/Shaky Handheld.truth.json" <<'PYEOF'
import json, math, sys
fr = []
for n in range(240):
    t = n / 30
    sx = 300 + 50 * t + 40 * math.sin(2 * math.pi * 1.7 * t + 0.3) + 22 * math.sin(2 * math.pi * 4.3 * t + 1.1) + 9 * math.sin(2 * math.pi * 9.1 * t + 2.0)
    sy = 270 + 30 * math.sin(2 * math.pi * 2.1 * t + 0.7) + 18 * math.sin(2 * math.pi * 5.3 * t + 2.3) + 7 * math.sin(2 * math.pi * 11.3 * t + 0.4)
    rot = 0.8 * math.sin(2 * math.pi * 1.3 * t) + 0.4 * math.sin(2 * math.pi * 3.7 * t + 1)
    x, y = math.floor(sx + 0.5), math.floor(sy + 0.5)
    fr.append({"frame": n, "crop_x": x, "crop_y": y, "pan_x": round(300 + 50 * t, 4), "pan_y": 270,
               "jitter_x": round(x - (300 + 50 * t), 4), "jitter_y": y - 270, "rotation_cw_deg": round(rot, 5)})
json.dump({"source": "2880x1620 still, rotated clockwise about its center by rotation_cw_deg, then a 1920x1080 window cropped at crop_x, crop_y",
           "intended_motion": "pan right 50 px per second, no vertical motion, no rotation",
           "shake": "jitter_x, jitter_y and rotation_cw_deg are the unwanted camera shake a stabilizer should remove",
           "fps": 30, "frames": fr}, open(sys.argv[1], "w"), indent=1)
PYEOF
    rm -f "$TMP/shake_still.png"
fi

# ---------------------------------------------------------------------------------------------
# Scene cuts: 20 s at 30 fps, hard cuts at known frames, one 1 s dissolve (not a hard cut) and
# a 3-frame camera flash (not a cut either).
if need "$L/video/Scene Cuts.mp4"; then
    # setpts drops the frame rate in ffmpeg 7, and xfade needs it, so fps runs again after it.
    shot() { echo "scale=1920:1080:flags=neighbor,fps=30,format=yuv420p,setsar=1,trim=end_frame=$1,setpts=PTS-STARTPTS,fps=30,drawtext=fontfile=$SANS:fontsize=110:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=20:x=(w-tw)/2:y=h-220:text='SHOT $2'"; }
    ff -f lavfi -t 3 -i "testsrc2=s=1920x1080:r=30" \
       -f lavfi -t 3 -i "mandelbrot=s=960x540:r=30:end_scale=0.05" \
       -f lavfi -t 3 -i "life=s=480x270:r=30:mold=10:ratio=0.1:death_color=#202060:life_color=#40ff80" \
       -f lavfi -t 3 -i "color=c=0xC0182A:s=1920x1080:r=30" \
       -f lavfi -t 5 -i "smptehdbars=s=1920x1080:r=30" \
       -f lavfi -t 5 -i "gradients=s=1920x1080:r=30:speed=0.05:c0=0x2a9d8f:c1=0xe9c46a:c2=0xf4a261:nb_colors=3" \
       -f lavfi -t 3 -i "testsrc=s=1920x1080:r=30" \
       -f lavfi -t 4 -i "cellauto=s=960x540:r=30:rule=110" \
       -f lavfi -t 4 -i "pal75bars=s=1920x1080:r=30" \
       -filter_complex "[0:v]$(shot 60 1)[s1];[1:v]$(shot 45 2)[s2];[2:v]$(shot 75 3)[s3];[3:v]$(shot 15 4)[s4];color=white:s=120x120:r=30:d=5[box5];[4:v][box5]overlay=x='mod(t*600,1800)':y=500,$(shot 105 5)[s5];[5:v]$(shot 101 6)[s6];[6:v]$(shot 49 7)[s7];[7:v]$(shot 90 8)[s8];[8:v]$(shot 90 9)[s9];[s7][s8]xfade=transition=fade:duration=1:offset=0.6333[x78];[s1][s2][s3][s4][s5][s6][x78][s9]concat=n=8:v=1:a=0,drawbox=x=0:y=0:w=iw:h=ih:color=white@0.9:t=fill:enable='between(n,555,557)',$(burn 'SCENE CUTS' 44)[v]" \
       -map "[v]" -c:v libx264 -preset veryfast -crf 20 -g 60 -pix_fmt yuv420p "$L/video/Scene Cuts.mp4"
    cat > "$L/truth/Scene Cuts.truth.json" <<'EOF'
{
 "fps": 30,
 "frames": 600,
 "hard_cuts_frames": [60, 105, 180, 195, 300, 401, 510],
 "hard_cuts_seconds": [2.0, 3.5, 6.0, 6.5, 10.0, 13.366667, 17.0],
 "dissolve": {"from_frame": 420, "to_frame": 450, "from": 14.0, "to": 15.0, "note": "1 s cross fade from shot 7 to shot 8; not a hard cut"},
 "flash_frames": [555, 556, 557],
 "flash_note": "white flash inside shot 9 (camera flash); not a cut",
 "shots": [
  {"shot": 1, "from_frame": 0, "to_frame": 60, "content": "testsrc2"},
  {"shot": 2, "from_frame": 60, "to_frame": 105, "content": "mandelbrot zoom"},
  {"shot": 3, "from_frame": 105, "to_frame": 180, "content": "game of life"},
  {"shot": 4, "from_frame": 180, "to_frame": 195, "content": "solid red, 15 frames"},
  {"shot": 5, "from_frame": 195, "to_frame": 300, "content": "SMPTE HD bars with a moving box"},
  {"shot": 6, "from_frame": 300, "to_frame": 401, "content": "moving gradient"},
  {"shot": 7, "from_frame": 401, "to_frame": 450, "content": "testsrc, dissolves out over 420 to 450"},
  {"shot": 8, "from_frame": 420, "to_frame": 510, "content": "cellular automaton rule 110"},
  {"shot": 9, "from_frame": 510, "to_frame": 600, "content": "PAL bars, flash at 555 to 557"}
 ]
}
EOF
fi

# ---------------------------------------------------------------------------------------------
# Odds and ends that trip editors up.
# Long GOP: keyframe only every 300 frames (10 s), B-frames, big frame number. Worst case for
# frame-accurate seeking and the scrub target.
if need "$L/video/Long GOP 1080p30 60s.mp4"; then
    ff -f lavfi -i "testsrc2=s=1920x1080:r=30:d=60" -i "$MUSIC" \
        -vf "drawtext=fontfile=$MONO:fontsize=260:fontcolor=white:box=1:boxcolor=black@0.75:boxborderw=24:x=(w-tw)/2:y=(h-th)/2:text='%{frame_num}',$(burn 'LONG GOP 300')" \
        -t 60 -c:v libx264 -preset veryfast -crf 26 -g 300 -keyint_min 300 -sc_threshold 0 -bf 3 -pix_fmt yuv420p \
        -c:a aac -b:a 128k "$L/video/Long GOP 1080p30 60s.mp4"
fi
# HDV-style anamorphic: stored 1440x1080 with SAR 4:3, displays 1920x1080. The box is stored
# 300x400 and must show as a square.
if need "$L/video/HDV Anamorphic 1440x1080.mp4"; then
    ff -f lavfi -i "testsrc2=s=1440x1080:r=25:d=4" \
        -vf "drawbox=x=570:y=340:w=300:h=400:color=white:t=8,drawtext=fontfile=$SANS:fontsize=48:fontcolor=white:x=560:y=760:text='SQUARE',$(burn 'ANAMORPHIC SAR 4 3' 40),setsar=4/3" \
        -c:v libx264 -preset veryfast -crf 20 -pix_fmt yuv420p "$L/video/HDV Anamorphic 1440x1080.mp4"
fi
# Two audio streams (lav mic and music), like a camera with two inputs.
if need "$L/video/Two Audio Streams.mov"; then
    ff -f lavfi -i "testsrc2=s=1280x720:r=30:d=8" -i "$TALK" -i "$MUSIC" \
        -vf "$(burn 'TWO AUDIO STREAMS' 40)" -map 0:v -map 1:a -map 2:a -t 8 \
        -c:v libx264 -preset veryfast -crf 22 -pix_fmt yuv420p -c:a aac -b:a 128k \
        -metadata:s:a:0 title="Lav Mic" -metadata:s:a:0 handler_name="Lav Mic" -metadata:s:a:1 title="Music" -metadata:s:a:1 handler_name="Music" "$L/video/Two Audio Streams.mov"
fi

rm -rf "$TMP"
echo "library done: $(du -sh "$L" | cut -f1)"
