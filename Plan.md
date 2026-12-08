# Razor - Plan

A native video editor in Rust. It's a normal timeline editor with an Ask AI box, and Claude can edit the whole timeline: cuts, trims, moving clips, text and audio. No Electron and no browser, just one .exe. "Razor" is a working name (it's the cut tool in Premiere) and changing it later costs nothing.

Written Tuesday Dec 8, 2026, from the reminder "Build An AI Video Editor".

## What v1 is and isn't

**In:** importing footage, music and images; a media bin; video, audio and text tracks; select, move, trim, split, ripple delete, snapping and zoom; waveforms and thumbnails on clips; smooth playback and scrubbing; J/K/L and the rest of Premiere's shortcuts; undo and redo; autosave; 9:16, 16:9, 1:1 and 4:5 canvases; position, scale, crop and opacity; fades and crossfades; volume and ducking; speed; text with real fonts (SF Pro is on F:); color presets (LUTs); captions from the transcript; export to MP4.

**Out of v1:** a keyframe graph editor, masks, motion tracking, plugins, multicam and HDR. Everything here gets built from scratch, so v1 is a fast, solid editor for reels, app videos and Mustangs content, not a Premiere replacement.

## Speed targets

These are the numbers it has to hit on your i7-4790 and R7, or it isn't done:

- Opens in under a second.
- The timeline UI runs at 60 fps with a 30-minute project loaded.
- Plays three stacked 1080p layers at full frame rate without dropping frames.
- A scrub shows the new frame in under 50 ms.
- Uses under 1 GB of RAM, and close to 0% CPU while it's sitting idle.

## Stack

| Part | What | Why |
|---|---|---|
| Language | Rust | Native speed, one exe, no garbage-collector pauses during playback |
| UI | egui 0.38 + eframe | Draws everything on the GPU. The timeline is custom-drawn, so it stays fast with thousands of clips |
| GPU | wgpu 31 (DX12 or Vulkan) | The R7 runs D3D12 at feature level 12_0 (Fortnite does). Phase 0 picks whichever backend is smoother |
| Decode | ffmpeg-next 9.1, linked to the FFmpeg 8.1 libraries | Decodes inside the app, so there are no ffmpeg processes and no pipes. H.264 up to 1080p decodes on the R7's hardware |
| Compositor | Own wgpu shaders | Converts YUV to RGB on the GPU and handles transform, crop, opacity, fades, LUTs and text. Preview and export run the same code, so the export matches what you saw |
| Text | cosmic-text | Proper font shaping for titles and captions |
| Audio | cpal | Its own real-time mixer thread. Audio is the master clock, so picture follows sound and sync never drifts |
| AI link | rmcp 3.12 (official Rust MCP SDK) | Claude's timeline tools. A tool can return images, so Claude can actually look at frames |

## How it fits together

```
razor.exe
  ui        bin, viewer, timeline, inspector, Ask AI panel
  project   timeline model (JSON on disk), edit operations, undo stack
  decode    one decoder thread per visible clip, frame cache on the GPU
  compose   wgpu compositor (same code for preview and export)
  audio     cpal mixer, waveform peak cache
  ai        runs Claude, streams its replies into the panel
  mcp       "razor.exe mcp" mode: the tool server Claude talks to

razor-render (Linux build of project + decode + compose, no UI)
  runs on the helper: draws frames on the HD 8570 over Vulkan, encodes with x264
```

The project file is plain JSON: tracks, then clips, with the media file, in and out points, timeline position, speed, volume, fades, transform and text. Claude edits that same model through tools, so it can never do anything you couldn't do by hand.

## Your footage on this PC

- **iPhone HEVC and 4K:** the R7 has no HEVC decoder, and 4K software decode won't play smoothly. Those files get proxies: 540p H.264, a keyframe every 12 frames, no B-frames, tuned for fast decode. A proxy scrubs instantly and plays several layers at once.
- **Proxies are made on the helper,** in the background, through helper.sh. The original plays (dropping frames if it has to) until its proxy lands. Proxies live in `F:\Space\Razor\Proxies`.
- **1080p H.264 and smaller** plays straight from the original on the R7's hardware decoder. No proxy needed.
- **Rotation:** iPhone files report 1920x1080 even when they're vertical, so rotation gets read from the side data on import.

## Export

- **Default: on the helper.** razor-render gets the project and the original media, renders with the same compositor, encodes x264 and copies the MP4 back. The app shows progress, and the helper's own screen shows the job like every other render.
- **"Export here (full power)":** renders on this PC with h264_amf on the R7. If FreeCast's replay buffer already holds the AMF session, it falls back to x264, because two AMF sessions stall each other.
- **Checking every export:** frames get pulled from the MP4 at several timestamps and compared with the preview frames, because ffmpeg-style tools exit fine on broken output.

## Ask AI

**How Claude runs:** the panel starts `claude -p` with stream-json in and out, the same way Atlas runs. That puts it on your Max plan login: no API key, no per-token bill, but it counts toward your plan limits. Built-in tools are switched off (`--tools ""`), and only Razor's MCP server is loaded (`--mcp-config`, `--strict-mcp-config`), so Claude can touch the timeline and nothing else on the PC. Each project keeps its own Claude session, so "now make it shorter" remembers what came before.

**What Claude knows about your footage.** On import, the helper works these out in the background and Claude reads them through tools:

- A word-by-word transcript. faster-whisper 1.2.1 and the base.en model are already on the helper in `~/cb`; Phase 3 tests whether small.en fits in 4 GB for better accuracy.
- Silences (ffmpeg silencedetect).
- Scene cuts (ffmpeg scdet).
- Loudness.
- A thumbnail strip.

**Tools Claude gets:**

- **Read:** `get_project`, `get_clip`, `list_media`, `media_info`, `transcript`, `find_silences`, `find_scenes`, `loudness`, `look` (returns real frames at any times, so it sees what it's cutting).
- **Edit:** `add_clip`, `split`, `trim`, `ripple_delete`, `delete`, `move`, `set_speed`, `set_volume`, `fade`, `crossfade`, `duck`, `add_text`, `style_text`, `set_transform`, `set_canvas`, `color`, `captions`, `add_marker`, and `batch` (many edits applied at once).

**How AI edits behave:**

- Everything Claude does for one message is one undo step. One Ctrl+Z takes the whole thing back.
- Clips Claude touched light up on the timeline, and the panel lists each change in one line.
- You can keep editing by hand while it works. Its edits apply on top of whatever's current, not a stale copy.
- A Stop button kills the run, and its half-done edits roll back as one step.

**Test prompts the AI has to pass before it's done:**

1. "Cut the dead air."
2. "Make a 30 second vertical reel from the best bits."
3. "Add captions."
4. "Duck the music when I'm talking."
5. "Put a title at the start that says ___."
6. "Tighten the cuts on beat."

## Build setup (C: stays untouched)

- **Rust:** rustup with `RUSTUP_HOME=F:\Space\rustup` and `CARGO_HOME=F:\Space\cargo`. Build output goes to `F:\Space\Razor\Build`.
- **Compiler:** the GNU target (`x86_64-pc-windows-gnu`) with the WinLibs gcc 16.2 that's already on F:. That skips Visual Studio Build Tools, which is several GB, most of it on C:.
- **FFmpeg:** FFmpeg 8.1 shared dev libraries on F:.
- **libclang** (ffmpeg-next needs it to generate bindings): LLVM goes on F:, since WinLibs here has no clang.
- **Fallback:** if the GNU target fights the FFmpeg bindings, switch to the MSVC Build Tools, installed to F: as far as the installer allows. That's Phase 0's call.
- **Helper:** rustup on the helper, or a Linux build cross-compiled in the WSL Ubuntu on F:. Whichever is faster wins, since the helper only has 4 GB.

## Phases

**Phase 0: prove the risky parts (one session).** Each one is go or no-go before any real building:

1. An egui + wgpu window running smoothly on the R7 (DX12 vs Vulkan).
2. ffmpeg-next decoding one of your iPhone clips into a GPU texture faster than real time.
3. cpal playing audio in sync with that picture.
4. `claude -p` calling an rmcp tool that edits a dummy timeline and returns a frame Claude can see, on your Max login. This step also checks that your global CLAUDE.md, memory and hooks (the /watch SessionStart hook) stay out of the editor's Claude runs.
5. razor-render drawing a frame headless on the helper's HD 8570 over Vulkan.

**Phase 1: editor core.**

- Import and the media bin.
- Proxies on the helper.
- Tracks and clips: select, move, trim, split, ripple delete, snapping, zoom.
- Waveforms and thumbnails.
- The viewer with A/V sync, and J/K/L.
- Undo and redo, save and autosave.
- Canvas presets.

**Phase 2: effects, text and export.**

- Transform, crop and opacity.
- Fades and crossfades.
- Volume and ducking.
- Speed.
- Text clips.
- LUTs.
- Export on the helper and locally, checked frame by frame against the preview.

**Phase 3: Ask AI.**

- The analysis pipeline on the helper.
- The MCP tools.
- The chat panel with streaming.
- Undo grouping and change highlights.
- Passing the six test prompts above.

**Phase 4: ship.**

- Speed tests against the targets above.
- Flat dark UI polish.
- One folder with razor.exe and its FFmpeg DLLs.
- The private repo barongartner/Razor, a README and a release.

## Risks

- **GPU and driver:** the R7 runs a frozen 2022 driver (Adrenalin 22.6.1). wgpu should be fine on DX12, but Phase 0 proves it before anything else gets built on top.
- **FFmpeg bindings on Windows:** the build is the most likely place to lose time. The MSVC fallback is planned.
- **Helper RAM:** 4 GB caps export and Whisper. They run one job at a time, never at once.
- **Plan limits:** long AI sessions with lots of `look` calls burn through your plan usage. Frames go out small (about 480 px wide) unless Claude asks for detail.
- **Size:** this is a lot of code. The phases exist so you have a usable editor after Phase 2, even before the AI is in.
