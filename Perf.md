# Razor - UI performance

How the editor keeps the UI thread from waiting, how to measure it, and the numbers. The rule:
nothing on the UI thread touches the disk, probes or decodes media, waits on another thread's
lock for long, or submits GPU work of its own. Slow work runs on a worker and the UI polls for
the result each frame.

## Measuring

Two switches, both off by default. Neither ever draws numbers in the window (the status bar
shows the save state and the GPU, nothing live).

**Frame profiler.** `RAZOR_PROFILE=1` writes one line per UI frame to `Profile.log` in
Razor's folder (or `RAZOR_PROFILE_OUT=<file>`): the frame's UI milliseconds and its five
slowest spans. On exit it appends p50, p95 and max per span. Spans cover the frame's stages
(menu bar, dock, wire tick, background polling, playback clock) and every dock tab by name.
Add one anywhere with `let _s = crate::profile::span("name");`; off, a span costs one atomic
load.

**Benchmark.** `RAZOR_SHOT_PERF=<folder of clips>` (a `RAZOR_SHOT` step, see
`crates/razor-app/src/wire/perf.rs`) imports the clips, builds a 200 item timeline on 10 tracks
(5 video, 5 audio, linked pairs, one History edit), waits for thumbnails and waveforms, then
runs seven phases and writes p50/p95/max per phase:

| Phase | What it does each frame |
|---|---|
| zoom | Sweeps from fit to frame level and back around the playhead |
| pan | Scrolls the whole sequence, zoomed in 8x |
| scrub | Seeks the playhead to a new time |
| play | Plays at 1x |
| drag | Drags a linked clip with snapping (the timeline's scripted drag) |
| trim | Live ripple trim, a new delta every frame |
| slider | Changes Scale on the top clip the way the inspector previews a dragged slider (a new revision every frame) |

Columns: **UI** is `RazorApp::ui` (everything the app does on the UI thread), **CPU** is
eframe's whole frame on the CPU (UI plus tessellation, egui-wgpu buffers and the submit),
**interval** is wall time between frames.

```bash
bash crates/razor-app/bench/make-clips.sh /some/folder        # 20 test clips, 640x360, 6 s
RAZOR_SHOT=out.png RAZOR_SHOT_PERF=/some/folder RAZOR_PROFILE=1 ./Razor
# RAZOR_SHOT_PERF_FRAMES=<n> frames per phase (240), RAZOR_SHOT_PERF_CLIPS=<n> clips per
# track pair (20; 190 makes a 1900 item timeline), RAZOR_SHOT_PERF_OUT=<report file>
```

On Baron's PC make the clips on the render helper (they're tiny, but that's the rule) and run
the benchmark on the main PC: it's the R7 and the i7-4790 that matter.

## Numbers

Measured in a cloud container under xvfb with llvmpipe (software Vulkan, 4 cores), 1904x1150
window, 240 frames per phase, the 200 item timeline. "Before" is the code this branch started
from (e34eb95) with only the profiler and benchmark added; "after" is this branch. UI ms is the
number this work is about; CPU and interval are dominated by llvmpipe rasterizing on the CPU
and say little about the R7. Run it on Baron's PC for real numbers.

UI ms, p50 / p95 / max:

| Phase | Before | After |
|---|---|---|
| zoom | 1.14 / 1.65 / 18.93 | 1.00 / 1.66 / 2.14 |
| pan | 1.09 / 1.49 / 2.07 | 0.94 / 1.38 / 2.48 |
| scrub | 1.70 / 5.09 / 12.03 | 1.70 / 4.21 / 7.36 |
| play | 5.79 / 9.95 / 17.94 | 1.64 / 2.46 / 5.79 |
| drag | 1.24 / 1.74 / 3.85 | 1.10 / 1.56 / 3.57 |
| trim | 1.08 / 1.59 / 3.78 | 1.04 / 1.38 / 3.67 |
| slider | 3.04 / 19.43 / 36.31 | 1.82 / 3.20 / 5.36 |
| all | 1.39 / 11.25 / 36.31 | 1.27 / 2.48 / 7.36 |

Color page (scopes visible), play phase, UI ms p50 / p95 / max: before 6.38 / 13.43 / 15.65,
after 0.72 / 1.03 / 3.65.

A second run of each gave the same picture (before / after, UI ms p50 / p95 / max): play
5.81 / 10.31 / 14.18 vs 1.48 / 2.25 / 4.09, slider 3.31 / 17.79 / 29.31 vs 2.02 / 3.26 / 5.13,
all phases 1.29 / 11.07 / 29.31 vs 1.26 / 2.46 / 5.83.

1900 item timeline (`RAZOR_SHOT_PERF_CLIPS=190`, 9:20 long, after only, 120 frames a phase),
UI ms p50 / p95 / max:

| Phase | After |
|---|---|
| zoom | 1.15 / 3.03 / 3.46 |
| pan | 1.46 / 2.16 / 2.90 |
| scrub | 3.19 / 6.26 / 13.99 |
| play | 2.90 / 4.56 / 9.12 |
| drag | 1.84 / 2.63 / 5.11 |
| trim | 1.77 / 2.43 / 2.74 |
| slider | 6.55 / 10.80 / 12.90 |

The live trim at this size was about 10 ms a frame with the whole-sequence copy (the timeline
agent's measurement on 1882 items). The slider is now the slowest phase at this size, and
that is the per-revision Project clone below.


## What moved off the UI thread

- **Monitor display blit** (`wire/monitor.rs`). Each new engine frame was converted to an
  sRGB display texture with a command buffer the UI thread submitted itself, and that
  `queue.submit` waited on the render thread's uploads: 4 to 10 ms of every frame while
  playing or scrubbing. The pass is now recorded into egui's own encoder from a paint
  callback, and the display texture is the monitor's size (1/16 scale steps, never bigger
  than the source) instead of the source's.
- **Scopes** (`wire/hooks.rs`). Same cause, 6 to 20 ms a frame on the Color page while
  playing. A scope at an unchanged size is encoded inside egui's frame; only the first draw
  at a new size submits.
- **Settings** save on a background writer instead of writing Settings.json (every dock
  layout) on the UI thread after a page switch or panel move.
- **Export panel**'s "output exists" check runs on a worker (it was a stat every frame, and
  the output can be on a network share).
- **Analysis**: razor-analysis wrote jobs.json to disk while holding the queue mutex the UI
  thread takes; it now writes after releasing it. Job progress events no longer re-run
  `sync_project` (only state changes do). Jobs for imported media are submitted on a worker
  (submitting stats old outputs under the lock).
- **Transcripts** load and parse on a worker; no job list copy or cache-folder stat per call;
  the panel measures each word's width once instead of shaping the whole transcript on every
  revision.
- **Import** expands dropped folders on the import thread.
- **Save-changes question**: "Save" goes through the background save, then New/Open/Quit.
- **Thumbnails**: new textures are budgeted to about 2 MB a frame (they were unbounded on a
  zoom). Sheets are decoded into egui images on the worker. `ClipVisuals::sheet_thumbnail`
  hands out tiles as cells of whole sheet textures so a track's thumbnails batch into a few
  draw calls; the timeline switches to it in draw.rs (being reworked on timeline-feel:
  call `sheet_thumbnail` and draw with `Thumb::uv_of(uv)`).
- **Live trims** restore only the dragged items' tracks between previews instead of
  deep-copying the whole sequence on every mouse move.
- **Per-revision work**: History::commit clones the project once instead of twice; the media
  bin lowercases sort keys once per rebuild instead of twice per comparison; visuals.sync and
  the Ask AI editor state no longer allocate every frame; meters take one snapshot a frame.
- **Status bar** no longer shows live UI and timeline milliseconds.

## Startup

Target: the window's first frame under 1 s after the process starts, on a slow PC.

`RAZOR_PROFILE=1` logs it once (stderr and a `# startup:` line in Profile.log): the time from
process start (the OS's process creation time, so DLL loading before `main` counts) to the
first painted frame, and every startup step over 5 ms. "Painted" is the start of the second UI
frame, which eframe only runs after presenting the first. A second line says when the playback
runtime got connected. Steps: `desktop::startup::step` (a closure) or `laps().lap("name")`.

What made it faster (`src/desktop/startup.rs`, `wire::install_later`):

- **The playback runtime** (decode hub, render and audio threads, opening the sound device),
  **the compositor's pipelines** and **the scopes'** are built on a worker while the first
  frame draws; the first frame after it connects them (about 2 ms on the UI thread, with the
  rest of `wire`: monitors, thumbnails and waveforms sync, the analysis queue (already on a
  worker), the helper probe (already a thread), the Ask AI tool server, the export, previews
  and grade hooks). The monitors say "not connected" for that moment. Screenshot runs
  (`RAZOR_SHOT`) still connect everything up front because their scripts drive the first
  frames.
- **The GPU device** opens on a thread while the project file loads.
- Command line media imports after the first frame.

Measured under xvfb with llvmpipe (`RAZOR_GPU=llvmpipe`), median of 5 runs, process start to
first painted frame (`taskset -c 0` for one core):

| Run | Before | After |
|---|---|---|
| Empty project, 4 cores | 350 ms | 226 ms |
| Empty project, 1 core | 420 ms | 293 ms |
| 1847-item project (5.7 MB), 4 cores | 390 ms | 240 ms |
| 1847-item project, 1 core | 710 ms | 348 ms |

The playback runtime is connected about 100 ms (4 cores) to 600 ms (1 core) after the first
frame. What's left before the first frame: about 40 ms before `main` (loading the FFmpeg
libraries), 60 to 110 ms opening the GPU device, about 35 ms making the window, 10 to 30 ms
laying out the first frame. On Windows the FFmpeg DLLs load before `main` too; an MSVC build
could delay-load them (`/DELAYLOAD`), the GNU build Baron uses can't.

## Left to do

- **A whole Project clone per revision** in `wire::tick` (for the engine, Ask AI and export
  snapshots): 0.34 ms on the 200 item timeline, growing with the project. While a slider is
  dragged that's every frame. Making it cheap needs razor-core's Project to share unchanged
  sequences (Arc'd tracks or sequences, copy on write), which touches every crate.
- **History** still clones the project at the start of each edit and deep-compares it at the
  end; same fix as above.
- **eframe's own frame** (tessellation, egui-wgpu buffer upload, submit, present) can't be
  separated from llvmpipe here. Measure it on the R7 with the benchmark's CPU column.
- **Timeline drawing** (src/timeline/draw.rs, mod.rs) is being reworked on timeline-feel and
  was left alone, apart from the live-trim restore (two lines in update_drag) and the
  `sheet_thumbnail` hook it can adopt.
- **A scope's first draw at a new size** (resizing the Scopes panel) still submits on the UI
  thread.
- **eframe serializes egui's memory every 30 s** on the UI thread (the write is on its own
  thread).
- Not done here: a crash report relayed from another session (wgpu "Failed to wait for GPU
  to come idle" panic on surface reconfigure on the R7, wanting an error handler, device-lost
  recovery and a panic-hook autosave). It's outside this branch's job and needs assigning.
