# Razor - Features

These are the basic features Premiere Pro, Final Cut Pro and DaVinci Resolve all share, pulled from their late-2026 feature lists, plus the parts of each that matter for reels, app videos and Mustangs content. Every item gets ticked here when it's built and tested on real footage.

**Tiers:**

- **Core** is v1: a full editor you can cut a real video in.
- **Next** comes right after Core.
- **Later** is possible on this hardware but slow or heavy, so it's last.
- **Not building** explains why at the bottom.

## Project and media

| Feature | Tier | Done |
|---|---|---|
| Projects: new, open, save, autosave, version history | Core | |
| Media bin: import by drag and drop, bins, list and thumbnail views, search | Core | |
| Labels, colors, ratings (favorite / reject), notes on clips | Core | |
| Formats through FFmpeg: H.264, HEVC, ProRes, DNxHR, AV1, VP9, MP4, MOV, MKV, images, WAV, MP3, AAC, FLAC | Core | |
| iPhone rotation read from metadata on import | Core | |
| Proxies made on the helper for HEVC and 4K, with an on/off toggle | Core | |
| Relink missing media | Core | |
| iPhone and camera import over USB: originals only, checksum-verified, skips what's already in, bins by the day it was shot | Core | |
| iCloud Photos import with quick previews: small copies made ahead for the clips on screen, originals given back to iCloud | Next | Yes |
| Card offload: clone a card to several drives with checksums, resumable, with a report | Next | |
| Project manager: collect files and copy, consolidate and trim with handles, remove unused, find duplicates, archive and restore, clean caches | Next | Yes |
| Background analysis on the helper: transcript, silences, scene cuts, beats, loudness | Core | |
| Smart bins (auto-filled by type, rating, label or search) | Next | |
| Search footage by what's said in it (transcript search) | Next | |
| Search footage by what's on screen (visual search) | Later | |

## Editing

| Feature | Tier | Done |
|---|---|---|
| Source monitor and program monitor, mark in and out | Core | Yes |
| Timeline with any number of video and audio tracks | Core | |
| Track targeting, lock, mute, solo, hide | Core | |
| Insert, overwrite, append, replace, three-point editing | Core | |
| Tools: Selection, Track Select, Razor, Ripple, Roll, Slip, Slide, Rate Stretch, Hand, Zoom, Text | Core | |
| Ripple delete, lift, extract, close gaps | Core | |
| Snapping, linked audio and video, grouping | Core | |
| Markers on the timeline and on clips, with colors, notes and chapter markers | Core | |
| Undo and redo, copy and paste, paste attributes | Core | |
| J/K/L shuttle, frame step, Premiere's shortcut layout, custom shortcuts | Core | |
| Several sequences open in tabs | Core | |
| Nested sequences (compound clips) | Core | |
| Adjustment layers | Core | |
| Speed and duration, reverse, freeze frame | Core | |
| Speed ramps (time remapping with keyframes) | Next | |
| Scene edit detection (split a rendered video back into its shots) | Next | |
| Text-based editing (cut the video by deleting words in the transcript) | Next | |
| Sync clips by audio waveform | Next | |
| Multicam editing with audio sync | Next | |
| Auto reframe to vertical or square, following the subject | Later | |
| Smooth slow motion (optical flow frame blending, rendered on the helper) | Later | |

## Effects, graphics and titles

| Feature | Tier | Done |
|---|---|---|
| Inspector: position, scale, rotation, anchor, crop, opacity, blend modes | Core | |
| Keyframes on every parameter, with ease and Bezier curves | Core | |
| Transitions: cross dissolve, dip to black and white, wipes, push, slide, zoom, audio crossfade | Core | |
| Effects: blurs, sharpen, vignette, glow, noise, mosaic, mirror, flip, lens distortion | Core | |
| Generators: solid color, gradient, bars, noise | Core | |
| Titles: any font, size, color, stroke, shadow, background box, alignment | Core | |
| Title animations: fade, slide, pop, typewriter, plus saved title styles | Core | |
| Shapes: rectangle, ellipse, line | Core | |
| Captions: auto from the transcript, styling, SRT import and export, burned in | Core | |
| Shape masks (rectangle, ellipse, pen) with feather and invert | Next | |
| Chroma key (green and blue screen) | Next | |
| Stabilization (rendered on the helper) | Next | |
| Mask and title tracking (follow a moving object) | Later | |
| AI object mask (pick a person or thing, it masks it every frame) | Later | |

## Color

| Feature | Tier | Done |
|---|---|---|
| Basic correction: exposure, contrast, highlights, shadows, whites, blacks, temperature, tint, saturation, vibrance | Core | |
| Color wheels: lift, gamma, gain, offset | Core | |
| Curves: RGB, plus hue vs saturation, hue vs hue, hue vs luma | Core | |
| LUTs (.cube), creative looks | Core | |
| Scopes: waveform, vectorscope, RGB parade, histogram | Core | |
| Before and after split view | Core | |
| Vignette | Core | |
| HSL qualifier (grade just one color) | Next | |
| Match color to a reference frame | Next | |
| One-click auto color and light | Next | |
| iPhone HDR clips (HLG, PQ, Dolby Vision 8.4) and Display P3 clips look right in the Rec.709 timeline: automatic tone mapping and gamut compression, choice of curve per sequence, override per clip | Core | |

## Audio

| Feature | Tier | Done |
|---|---|---|
| Waveforms on clips | Core | |
| Clip volume with keyframes, pan, fades | Core | |
| Track mixer with meters, mute, solo, track volume and pan, master bus | Core | |
| Audio effects: EQ, compressor, limiter, noise gate | Core | |
| Noise removal (runs live, no helper needed) | Core | |
| Loudness meter (LUFS) and normalize to a target (-14 LUFS for social) | Core | |
| Auto ducking (music drops under talking) | Core | |
| Voiceover recording | Core | |
| Speech Generator: type a script, get a voiceover clip with word timings (Kokoro on the helper, 11 voices) | Next | |
| Beat detection (markers on the beat, cut to music) | Next | |
| Enhance speech (heavier AI cleanup, rendered on the helper) | Next | |
| Reverb, de-esser, hum removal | Next | |

## Export

| Feature | Tier | Done |
|---|---|---|
| Presets: YouTube 1080p and 4K, Instagram Reel, TikTok, square, ProRes master, audio only | Core | |
| H.264, HEVC, ProRes, AV1 in MP4, MOV or MKV | Core | |
| Export on the helper by default, or here at full power | Core | |
| Export queue | Core | |
| Export captions (SRT), still frames (PNG), and the timeline as EDL, FCPXML and OpenTimelineIO | Core | |
| Every export checked frame by frame against the preview | Core | |
| Render previews for heavy sections | Next | |
| Smart rendering (unchanged sections copied, not re-encoded) | Next | |

## Ask AI

| Feature | Tier | Done |
|---|---|---|
| Ask AI panel: Claude edits the whole timeline through tools, on your Max login | Core | |
| Claude reads transcripts, silences, scenes, beats and loudness, and looks at real frames | Core | |
| Each AI message is one undo step, touched clips light up, Stop rolls it back | Core | |
| Passes the test prompts: cut the dead air, 30 second vertical reel, captions, duck the music, title card, tighten cuts on the beat | Core | |

## Interface

| Feature | Tier | Done |
|---|---|---|
| Pages like Resolve: Media, Cut, Edit, Color, Audio, Export | Core | |
| Cut page: one viewer (source, source tape of the whole bin, or timeline), media strip, overview timeline that always fits plus a detail timeline that follows the playhead; smart insert, append, ripple overwrite, close up, place on top, blade, ripple delete (Delete ripples there), ripple trims, swap by dragging | Core | |
| Dockable, resizable panels and saved workspaces | Core | |
| Second window for a second monitor: any panel can move there, full screen on its own, remembers its monitor | Next | |
| Flat dark theme | Core | |
| Opens in under a second, 60 fps timeline, smooth playback (targets in Plan.md) | Core | |

## Not building

- **Cloud and team features:** Frame.io, Team Projects, Productions, Blackmagic Cloud. These need their companies' servers.
- **Other companies' apps:** After Effects, Dynamic Link, Audition, Photoshop, Firefly, Adobe Fonts, Media Encoder, Motion, Compressor, Logic, Pixelmator, Apple Content Hub, and the iPad and iPhone apps.
- **Plugin systems:** UXP, FxPlug, OpenFX. Maybe later.
- **Camera RAW:** ARRI, RED, BRAW, Canon and Sony RAW need each company's SDK. ProRes RAW isn't open.
- **Generative AI:** Generative Extend, generated media, face aging and reshaping, Relight, depth maps, CineFocus. They need big GPU models your hardware can't run. (The Speech Generator moved up to Audio: Kokoro is small enough for the helper's CPU.)
- **Fusion-style node compositing,** 3D and particles. That's a whole separate app.
- **HDR, Dolby Vision, 360 and spatial video:** your monitors and GPU can't show them anyway. That means editing and exporting in HDR; HDR footage coming in gets tone mapped to SDR (see Color).
- **Content Credentials, and Resolve's Photo page.**
