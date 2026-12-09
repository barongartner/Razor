# Razor speed targets and how they get measured

Plan.md sets six numbers Razor has to hit on Baron's PC, or it isn't done. This file says exactly how each one is measured once the app is put together, so a pass means the same thing every time.

## The machine

- Baron's main PC: i7-4790 (4 cores, 8 threads), AMD R7 (Bonaire, 2 GB, driver frozen at Adrenalin 22.6.1), about 28 GB RAM, Windows 10, 1920x1200 monitor at 60 Hz.
- Release build only (`lowcargo.sh build -p razor-app --release`). Debug numbers don't count; `Report` marks them `debug_build: true`.
- Close what you can first. Other agents' cargo builds and helper jobs skew everything. FreeCast's replay buffer can stay (it's part of Baron's normal day), but write it in the report notes if it was running.
- Run every suite three times and keep the best of the three medians. Single runs on a shared PC are noise.

## The targets

| # | Target | Pass when |
|---|---|---|
| 1 | Opens in under a second | `first_frame` p95 under 1000 ms over 10 warm launches, with the Demo Reel project |
| 2 | Timeline UI at 60 fps with a 30-minute project | 59 fps or better, under 1% dropped frames, p99 frame interval under 25 ms, on the 60-minute Demo Long Hour (stricter than 30 minutes) |
| 3 | Three stacked 1080p layers at full frame rate | 0 dropped frames over 30 s of Demo Three Layers playback (after 0.5 s pre-roll), A/V drift under one frame |
| 4 | A scrub shows the new frame in under 50 ms | p95 of 200 scrub latencies under 50 ms on Demo Reel with proxies on |
| 5 | Under 1 GB of RAM | Peak working set and peak private bytes both under 1024 MB through the whole session script below |
| 6 | Close to 0% CPU while idle | Under 1% of one core averaged over 30 s idle (window visible), under 0.5% minimized, and no frames drawn while idle |

## Test material

Everything comes from `razor-testkit`, so every run uses the same projects and media:

- **Media:** the library at `F:\Space\Razor\TestMedia\Library` (manifest in `manifest.json`). Proxies for the HEVC 4K clip are made on the helper before a run, the same way the app makes them.
- **Projects:** `razor_testkit::demo(DemoKind::...)`, saved to `F:\Space\Razor\Bench\Projects\<name>.razorproj` by the harness before each run:
  - `Reel`: 29.4 s vertical reel, 7 clips of mixed codecs (iPhone HEVC 10-bit 4K with rotation, 1080p60 H.264, green screen, talking head, shaky, scene cuts, a 4K still), an alpha ProRes 4444 overlay, three titles, music, transitions, markers.
  - `ThreeLayers`: 30 s at 1080p30 of three multicam angles stacked (full frame, plus two half-size picture-in-picture layers), all 1080p30 H.264, angle A's audio.
  - `Long`: 60 minutes, exactly 3000 items on 3 video and 2 audio tracks, 360 markers, transitions on every 10th cut.
- **Worst case, reported but not part of the pass:** `Long GOP 1080p30 60s.mp4` (keyframe every 300 frames, B-frames) scrubbed without a proxy.

## What the app has to log

When `RAZOR_BENCH_LOG=<path>` is set (or `--bench-log <path>` is passed), Razor appends one JSON object per line. `t_ms` is milliseconds since the process was created (from `GetProcessTimes`, so it includes loader time before `main`). `razor_testkit::bench::read_events` reads the file and `pair_latencies` pairs events up.

| Event | When | `data` |
|---|---|---|
| `main` | first line of `main()` | |
| `window_shown` | the OS window is visible | |
| `project_loaded` | project JSON parsed and the model is ready | `{"items": n}` |
| `first_frame` | the first frame with the bin, viewer and timeline drawn has been presented | |
| `frame` | every presented UI frame | `{"ui_cpu_ms": f, "playing": bool}` |
| `present` | every viewer frame shown during playback | `{"seq_frame": n, "layers": n, "audio_ms": f}` |
| `scrub_request` | the playhead moved by a drag, a click or the bench script | `{"target_ms": f}` |
| `scrub_shown` | the viewer presented the frame for the latest request | `{"target_ms": f}` |
| `idle` | the bench script started an idle window | |

`--bench-exit-after <event>` makes the app quit right after logging that event, so launch timing needs no window management. `--bench-script <file>` runs a scripted session (the scripts below), driving the same input paths a mouse would.

## How each target is measured

### 1. Startup under 1 s

1. The harness writes `Demo Reel.razorproj` and runs one throwaway launch to warm the disk cache.
2. Ten launches of `Razor.exe --bench-log <log> --bench-exit-after first_frame "<Demo Reel.razorproj>"`, each with a fresh log.
3. Per launch, the `first_frame` `t_ms` is the sample. The harness's own wall time (from just before `spawn` to the log line appearing) is recorded too as a sanity check; it must be within 100 ms of `t_ms`.
4. `Report`: `Stats` named `startup_first_frame`, `Target::new("startup_first_frame", Metric::P95, 1000.0)`. Also report `window_shown` and `project_loaded` medians, so a miss says which part was slow.
5. One cold launch after a reboot is logged as a note, not a pass condition (Windows has no way to drop the file cache without admin tools).

### 2. Timeline at 60 fps with a big project

1. Open `Demo Long Hour.razorproj`, wait for `first_frame`, then 2 s for thumbnails and waveforms that are already cached.
2. Script `timeline.json`, 20 s, paused the whole time: zoom from the whole hour down to 1 s per 100 px and back (5 s), scroll the timeline end to end at constant speed (10 s), sweep the mouse over clips so hover highlights change (5 s). Thumbnails and waveforms not yet cached may load in the background; the UI may not wait on them.
3. Samples: intervals between consecutive `frame` events, fed to `FrameTimes::push_ms` with a 60 fps target. Also `ui_cpu_ms` of each frame as its own `Stats`.
4. Pass: `fps` 59 or better, `dropped_percent` under 1, interval p99 under 25 ms, and `ui_cpu_ms` p95 under 8 ms (headroom for the GPU on the R7).
5. A headless check runs in razor-app's tests too: timeline layout and culling for the whole Long demo at 10 zoom levels with `Bench`, p95 under 4 ms per frame. It catches regressions without a window.

### 3. Three 1080p layers at full rate

1. Open `Demo Three Layers.razorproj` with proxies off (1080p H.264 plays from the originals on the R7's decoder, per Plan.md).
2. Press play at 0, stop at 30 s (bench script `play30.json`).
3. From the `present` events after the first 0.5 s: a dropped frame is any `seq_frame` that's skipped or shown twice. Count them, and run the intervals through `FrameTimes` at 30 fps.
4. A/V drift: `audio_ms` (the audio clock when the frame was presented) minus the frame's own time. Its max absolute value over the run must stay under one frame (33.3 ms).
5. Pass: 0 dropped, max drift under 33.3 ms. A second, informational run uses three copies of `iPhone H264 1080p60.mov` on a 60 fps sequence, with the SYNC flash and beep checked by eye at 1, 2 and 3 s.

### 4. Scrub under 50 ms

1. Open `Demo Reel.razorproj` with proxies on and built, wait for `first_frame`.
2. Script `scrub.json`: 200 seeks to times drawn from a fixed seed, half of them small drags (1 to 10 frames from the last spot), half jumps anywhere in the sequence, 100 ms apart so each one finishes. Seeks land on every clip, so every codec in the reel gets hit, including frames under the alpha overlay and inside dissolves.
3. Samples: `pair_latencies(events, "scrub_request", "scrub_shown")`.
4. Pass: p95 under 50 ms. Report the median and max as well.
5. Informational: the same 200 seeks on a sequence holding only `Long GOP 1080p30 60s.mp4` with no proxy, to show what proxies buy. razor-media's own tests can run frame-accurate seeks on every library file with `Bench` and compare the burned-in frame numbers against the frame asked for.

### 5. Under 1 GB of RAM

1. One session, the harness sampling `bench::proc_stats_of(pid)` every 100 ms from launch to exit.
2. Session script `memory.json`: open Demo Long Hour, scroll it end to end, open Demo Reel, play it twice through, run the 200 scrubs, open the color page and the scopes, then go back to the timeline.
3. Values: peak `peak_rss` (working set) and peak `private` (commit) in MB. GPU memory isn't included; if the driver reports dedicated VRAM use, it goes in the notes.
4. Pass: both peaks under 1024 MB (`Target::value_max("peak_private_mb", 1024.0, "MB")`).

### 6. Idle near 0% CPU

1. Open Demo Reel, paused, playhead mid-clip. Wait 5 s for background work (thumbnails, waveforms, autosave) to settle.
2. `CpuMeter::start(Some(pid))`, then 30 s with no input and the window visible and focused. Read `percent()`.
3. Minimize the window, another 30 s, read again.
4. Count `frame` events during both windows: egui should repaint only when something changes, so it must be 0 (a blinking cursor or a running spinner counts as a bug).
5. Pass: under 1% of one core visible, under 0.5% minimized, 0 frames. Helper jobs the app is waiting on (a proxy render) must not change this: the app polls the helper at most once a second.

## razor-core on the long demo

`examples/core_bench.rs` times the project model on the 60 minute, 3000 item `Long` demo, so the UI's per-frame and per-edit work can be checked without the app:

```bash
bash /f/Space/Razor/Toolchain/lowcargo.sh run --release -p razor-testkit --example core_bench
```

- Frame graph: `resolve_frame` at random times, `resolve_frame_into` with one reused graph at random times and over consecutive frames (playback), `resolve_audio` for 100 ms blocks.
- Every common edit (split, trim, ripple trim, ripple delete, move, ripple insert, add effect, set keyframe) as `History::apply` (begin, op, commit), then undo and redo. `op` lines time the edit alone on a copy.
- `validate`, `to_json`, `from_json`, `save`, `load`.
- Targets, p95: `resolve_frame` under 20 us, every edit plus commit under 2 ms, undo and redo under 2 ms, save under 50 ms. It prints PASS or FAIL per target and writes a `razor-core` report.
- `--quick` takes fewer samples. `--no-op-alone` skips the per-sample project copies behind the `op` lines (they churn the heap and slow what runs after them); `--reverse` runs the edits in the opposite order. Run it on an otherwise idle machine: two full compares of the project per edit make the edit numbers sensitive to anything else using memory bandwidth.

## Using the bench module in crate tests

Crates that can measure a piece in isolation (decode, compositor, timeline layout, audio mixer) should use `razor_testkit::bench` in an ignored test, so it never slows the normal test run:

```rust
#[test]
#[ignore] // run with: lowcargo.sh test -p razor-media --release -- --ignored bench_
fn bench_seek_library() {
    use razor_testkit::bench::{Bench, Metric, Report, Target};
    let path = razor_testkit::require_media!(razor_testkit::id::IPHONE_H264_1080P60);
    let stats = Bench::new("seek_1080p60").warmup(5).iters(200).run(|| { /* seek and decode one frame */ });
    let mut r = Report::new("razor-media seek");
    r.add(stats).expect(Target::new("seek_1080p60", Metric::P95, 30.0));
    r.write_default().unwrap();
    assert!(r.passed(), "{}", r.summary());
}
```

Reports land in `F:\Space\Razor\Bench` (`$RAZOR_BENCH_DIR` to change it) as `<suite> <unix time>.json`, with the machine, every sample, and pass or fail for each target. Never write reports into the repo.
