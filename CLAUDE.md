# Razor

Native video editor in Rust with an Ask AI box where Claude edits the timeline. Plan: `Plan.md`. Feature checklist: `Features.md` (tick items when built and tested on real footage).

## Build

Always build through the wrapper. It sets the toolchain env and runs cargo at below-normal CPU priority so Baron's PC stays usable:

```bash
bash /f/Space/Razor/Toolchain/lowcargo.sh build -p <crate> -j 2
bash /f/Space/Razor/Toolchain/lowcargo.sh test -p <crate> -j 2
```

- Toolchain lives on F: (rustup, cargo, LLVM, FFmpeg 8.1 shared libs). Env: `F:\Space\Razor\Toolchain\env.sh`. C: is full: never put caches, builds or downloads on C:.
- Each parallel worker sets its own `CARGO_TARGET_DIR=F:\Space\Razor\Build\<worker>` before calling the wrapper, to avoid cargo lock fights. To skip compiling dependencies from scratch, copy `F:\Space\Razor\Build\base` to your dir once `F:\Space\Razor\Build\base.ready` exists.
- Use `-j 2` and build only your crate (`-p`). Never build the whole workspace in parallel work.
- `vendor/ffmpeg-sys-next` is patched (blocks clang 23's AMX tile type). Keep the `[patch]` in the root Cargo.toml.
- Running binaries needs the FFmpeg DLLs on PATH (the env script does that).

## Crates and owners

| Crate | What |
|---|---|
| razor-core | Project model, time (flicks), registry, ops, history, frame graph. Contract for everyone. |
| razor-gpu | GPU context, frame textures, `VideoPass` trait. |
| razor-media | Probe, decode, frame cache, thumbnails, waveforms. |
| razor-fx | Video effects, transitions, generators as passes. |
| razor-color | Color tools and scopes as passes. |
| razor-render | Compositor: FrameGraph to frame. |
| razor-audio | Playback, mixer, audio effects, meters, loudness. |
| razor-engine | Playback engine tying media, render and audio together. |
| razor-analysis | Background analysis and helper jobs. |
| razor-export | Render and encode, presets, queue, helper exports. |
| razor-interchange | EDL, FCPXML, OTIO, SRT, VTT. |
| razor-import | iPhone and camera import over USB (Shell, originals only, read-only on the device), checksum-verified copies and the import manifest, card offload (clone). |
| razor-ai | MCP tools for Claude and the claude runner. |
| razor-templates | Motion graphics template library (`assets/templates`, format in `assets/templates/Format.md`), font-backed text measuring, thumbnails. |
| razor-app | The `Razor.exe` UI. |
| razor-manage | Project manager: collect and copy, consolidate and trim with handles (stream copy, or exact to ProRes/DNxHR/H.264 on the helper), unused, duplicate and missing media, batch relink, archive and restore, space report, safe cache cleaning. |

## Shared contracts

- `razor-core` types and the `VideoPass` trait are shared. Add to them freely (new fields with `#[serde(default)]`, new methods, new ops files), but don't rename or remove anything another crate uses. Put new ops in a new file under `razor-core/src/ops/` and register it in `ops/mod.rs`.
- Effect ids live in `razor-core/src/registry/<domain>.rs`; each domain file has one owner. Every registered id needs an implementation.
- Time is always `razor_core::Time` (flicks). Frame and sample math goes through `Time` helpers.
- Edits happen only through `Project` ops inside a `History` transaction.

## Baron's rules that apply here

- No em dashes or en dashes in any repo file. ASCII hyphen only; rewrite the sentence instead of swapping the dash.
- Heavy batch work (proxies, transcripts, stabilize, optical flow, test renders, export encodes) runs on the render helper (10.0.0.9, `bash "/f/Space/Render Helper/helper.sh"`; doc at `F:\Space\Render Helper\Render Helper.md`), never on the main PC's CPU or GPUs unless Baron says full power. The helper has 4 GB RAM: one job at a time.
- The main PC's GPU (AMD R7, Bonaire, driver frozen at 2022) runs the UI and preview only.
- FreeCast may be holding the only working `h264_amf` session; never open a second AMF session while it runs. Default encoder is x264.
- No throwaway `.py` files. Inline Python via heredoc only.
- Never touch FreeCast, Atlas or any other project.
- Commit on your branch with author Baron (`Baron <barongartner@gmail.com>`, so his GitHub graph counts it). Agents on Baron's PC don't push; the integrator merges and pushes. Cloud sessions push their own `cloud/<name>` branch to origin (that's how their work gets merged) and never push to main.
- Verify visuals by looking at frames (save a PNG and read it). FFmpeg-style tools exit 0 on broken output.
