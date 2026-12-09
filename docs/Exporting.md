# Exporting

Pick a preset, check the output name, press Queue. That's most exports. This page covers the rest.

Open the Export page with **Shift+6** or **Ctrl+M**. Presets are on the left, settings on the right, and the queue at the bottom.

## Presets

**YouTube 1080p** is picked when you first open it.

| Group | Preset | What you get |
|---|---|---|
| Social | YouTube 1080p | MP4, H.264, short side 1080, constant quality 18. |
| Social | YouTube 4K | MP4, H.264, short side 2160, constant quality 18. |
| Social | Instagram Reel 1080x1920 | MP4, H.264, exactly 1080x1920, quality 19, capped at 20 Mbps. |
| Social | TikTok 1080x1920 | Same as Instagram Reel. |
| Social | Square 1080x1080 | Same settings, square. |
| Social | 4:5 1080x1350 | Same settings, 4:5 for the Instagram feed. |
| Master | ProRes 422 HQ master | MOV, ProRes 422 HQ, 10-bit, 24-bit PCM sound. For archiving or another editor. |
| Master | H.265 high quality | MP4, HEVC Main 10, quality 18. Half the size of H.264 for the same look. |
| Master | AV1 | MP4, AV1, 10-bit. Smallest file, slowest to make. |
| Audio | Audio only WAV (24-bit) | The mix as a WAV. |
| Audio | Audio only MP3 320k | The mix as an MP3. |
| Audio | Audio only AAC 320k | The mix as an .m4a. |
| Image | PNG still | The first frame of the range. |
| Image | PNG sequence | Every frame, as `<name> 1.png`, `<name> 2.png` and so on. |
| Image | GIF 480p 15 fps | An animated GIF, 480 pixels on the long side. |

The social and H.264 presets put a keyframe every 2 seconds and set fast start, which is what streaming sites want. Sound is AAC at 320 kbps, 48 kHz. Frame rate follows the sequence.

When the export's shape differs from the sequence (a wide sequence into a Reel preset), Razor letterboxes by default. Switch Fit to **Fill** to crop instead. For a real vertical edit, auto reframe the sequence first (see `Editing.md`).

## Your own presets

Change any setting and the preset gets a **CUSTOM** tag. Then:

- **Revert** goes back to the preset's settings.
- **Save Preset...** saves your settings under a name. Your presets are listed first, under My Presets.
- Right-click one of your presets to rename or delete it. Built-in presets can't be changed, so you can always get back to them.

Presets are saved in your settings folder, not in the project, so they're there for every project.

## Settings

Razor only shows choices that work together. A codec that can't go in the chosen format says so, like "(not in MP4)".

### Format

MP4, QuickTime (MOV), Matroska (MKV), WebM, WAV, MP3, AAC / M4A, FLAC, PNG still, PNG sequence, or Animated GIF. Turn **Audio** off to export picture only. **Fast start** (MP4 and MOV) lets a video start playing before it's fully downloaded. Leave it on.

### Video

- **Codec:** H.264, H.265 / HEVC, Apple ProRes, Avid DNxHR, VP9, AV1, H.264 (AMD hardware), PNG or GIF.
- **Picture:** bit depth and color sampling, from 8-bit 4:2:0 (what phones and the web expect) up to 10-bit 4:4:4 with alpha.
- **Size:** the sequence's size, a custom size (with Keep shape), or a fixed size: 1920 x 1080, 3840 x 2160, 2560 x 1440, 1280 x 720, 1080 x 1920, 1080 x 1350 or 1080 x 1080.
- **Fit**, when the shape differs: Letterbox (black bars), Fill (crop the middle) or Stretch.
- **Frame rate:** match the sequence, or pick one from 10 to 60 fps.
- **Keyframes:** Auto, or every so many seconds. 2 seconds is what streaming sites ask for.
- **Quality:** Constant quality, Target bitrate, or Two-pass bitrate. With constant quality, lower numbers mean better and bigger. Razor says what a number means in plain words, from "Near lossless, very big file" to "Low, small file". You can cap the bitrate too.
- **Speed:** how hard the encoder works. Slower makes a smaller file at the same quality. Medium is the balance.
- **Profile, Level, B-frames:** leave on the preset's values unless a site asks for something specific.
- **Color:** Rec.709 for almost everything. **Data levels:** Limited (TV). Full range looks washed out or crushed on phones and web players.

### Audio

- **Codec:** AAC, MP3, Opus, PCM 16 or 24-bit, or FLAC, plus bitrate, sample rate and channels.
- **Loudness:** turn on **Normalize to** and pick a target. Razor measures the whole export and sets its level:

| Target | For |
|---|---|
| -14 LUFS | Streaming and social (default) |
| -16 LUFS | Podcasts |
| -19 LUFS | Mono podcasts on phones |
| -23 LUFS | Broadcast (EBU R128) |
| -24 LUFS | Broadcast (ATSC A/85) |

**Peak limit** (default -1 dB) keeps the loudest peaks from clipping. Off means the mix goes out exactly as it plays.

### Captions

Shown when the sequence has captions.

- **SRT file alongside** (on by default) writes `<name>.srt` next to the video, or one file per caption track.
- **Burn into picture** follows each caption track's own setting unless you change it here.

### Output

- **Range:** Whole sequence (default), In to Out, or Work area (from the first selected clip to the end of the last).
- **Folder:** your Videos folder's NEW folder by default. Pick another with the folder button.
- **File name:** `{sequence}` by default. You can build names from `{sequence}`, `{preset}`, `{date}`, `{time}`, `{width}`, `{height}`, `{fps}` and `{codec}`. The panel shows exactly what it'll save as, and warns if a file with that name will be replaced.
- **Render on:** Render helper (default) or This PC (full power).
- **Verify after export:** on by default. Leave it on.
- **Smart render** copies stretches that haven't changed instead of encoding them again. It only helps when you're re-exporting something Razor exported before with the same preset. Camera footage always gets encoded. When smart render can't be used, Razor tells you why.

The footer shows the length, size, frame rate and an estimated file size. Problems are listed worst first, like "Can't export: ..." or a warning that the picture will be upscaled or stretched. When it says **Ready**, press **Queue on Helper** (or **Queue Here**).

## Where it renders

**On the render helper** (default). The helper renders with the same code as your preview, encodes the file, and copies it back. Your PC stays free to keep editing. Each file is uploaded once, so exporting again is quicker. If the helper doesn't answer, the export fails with "the render helper isn't answering: start it, or pick This PC to render here". It never quietly switches to your PC.

**This PC (full power)** renders here. It's slower and makes your PC busy. If you pick **H.264 (AMD hardware)** and FreeCast is running, Razor uses x264 instead and tells you, because only one program can hold that encoder.

## The queue

Exports run one at a time, in the order you queued them. Each job shows Queued, its progress and time left, then **Done, checked**, **Done**, **Failed** with the reason, or Cancelled. Click a job's X to cancel it: it stops at the next frame and deletes the half-made file. **Clear finished** tidies the list.

## Verification

With **Verify after export** on, Razor opens the finished file and checks:

- it has the picture and sound it should, at the right size, sample rate and channel count;
- it's the right length, with the right number of frames;
- five frames, including the first and last, match what the renderer drew.

A pass shows as **Done, checked**. A fail says exactly what's wrong, like "video is 1080x1080, expected 1080x1920" or "frame 3 at 12.4s: PSNR 21 dB, below 30.0". This is because an export can finish without any error and still be broken.

## Other exports

- **Timelines** for other editors: EDL, FCPXML, OpenTimelineIO and Premiere XML. See `Media and Projects.md` for what survives the trip.
- **Captions** on their own as SRT or WebVTT.
- **Stills:** the PNG still preset.
