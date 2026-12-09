# The Render Helper

The render helper is the Linux box in the laundry room. Razor sends it the heavy work so your PC stays quick for editing.

## What it is

- **Address:** 10.0.0.9. Razor reads it from `F:\Space\Render Helper\helper.conf` (`HOST=`) and falls back to 10.0.0.9.
- **Hardware:** an HD 8570 over Vulkan and 4 GB of RAM, running Debian 13.
- **Login:** user `baron`, key `~/.ssh/render_helper`.
- **The general helper doc** (other projects use it too): `F:\Space\Render Helper\Render Helper.md`, and `bash "/f/Space/Render Helper/helper.sh"`.

Razor talks to it over SSH using **Git's ssh** (`C:\Program Files\Git\usr\bin\ssh.exe`). The helper only accepts post-quantum key exchange, and the OpenSSH that comes with Windows can't do that.

## What runs on it

| Job | When | What you get |
|---|---|---|
| Proxies | After import, for files your PC can't play smoothly | 540p H.264 copies for smooth playback, in `F:\Space\Razor\Proxies` |
| Transcripts | After import, for anything with sound | Word-by-word text with times. Feeds captions, text-based editing, transcript search and Ask AI |
| Scene cuts | After import, for video | Where the shots change inside a file |
| Search indexing | After import | Lets you search footage by what's on screen. Samples a frame every 2 seconds |
| Audio role tagging | After import | Tags each file as dialogue, music, effects or ambience |
| Enhance Speech and Isolate Voice | When you add either effect | Clean dialogue, or dialogue split from the music and noise |
| Speech Generator | When you generate a voiceover | A voiceover clip from a script, with word timings |
| Reframe detection | When you auto reframe | Finds people in each shot so the vertical crop follows them |
| AI masks | When you mask a person or object | A matte for every frame of the clip |
| Stabilize | When you add Stabilize | The camera path the effect smooths |
| Optical flow | When you pick Optical Flow frame blending | Smooth in-between frames for slow motion |
| Consolidate transcodes | When the project manager trims to ProRes, DNxHR or H.264 | The trimmed media files |
| Exports | Every export, unless you pick full power | The finished file, checked and copied back to your PC |

Transcripts use the small.en model by default. It runs about 3 times faster than real time and gets names right more often than the faster base.en model, which you can pick instead.

### What runs on your PC instead

Silences, loudness, beats and color stats are worked out on your PC, because they're quick. So are playback, the timeline, scrubbing, scopes, live audio effects and the Ask AI conversation. Audio role tagging falls back to a simpler check on your PC when the helper is off.

### The order jobs run in

When several jobs wait, Razor runs the ones you're actively waiting on first: stabilize, optical flow and reframe detection, then proxies, then transcripts, then the rest. Jobs survive a restart of Razor, and a helper job keeps going if you close Razor. Analysis is tied to the file, not the project, so another project that uses the same file gets it for free. Undo never throws analysis away.

## One job at a time

The helper has 4 GB of RAM, so it runs **one heavy job at a time**. Jobs wait their turn on a lock (`~/razor-helper.lock`). Reframe also waits until there's at least 700 MB free. While a job waits you'll see something like "waiting for the helper (another job is running)" or "waiting for free RAM on the helper". That's normal. It isn't stuck.

Razor only sends files the helper needs, and remaps your Windows paths to the helper's copies. If a file the job needs is missing on the helper, the job stops before it starts rendering and tells you which file.

## Where things are kept

- On your PC: `F:\Space\Razor\Cache` holds analysis, search indexes, reframe results, AI masks, generated voiceovers and render previews. `F:\Space\Razor\Proxies` holds proxies. `F:\Space\Razor\Exports\Staging` holds trimmed copies of big files on their way to an export.
- On the helper: `~/razor/` holds Razor's tools and scripts, and `~/jobs/` holds working folders. Reframe media and export uploads unused for 14 days are cleaned up, and mask job folders after 7. Each file is uploaded for export once, so exporting again sends nothing new. A big file (50 MB or more) where you use under 60% is trimmed first, with a second of handle, so less goes over the network.

Results are cached. A search index is tied to the file (its path and size), so it's shared between projects. Once reframe detection has run for a clip, re-running reframe doesn't need the helper.

## When the helper is off

Everything you've already got keeps working. The editor itself never needs the helper.

| Feature | Helper off |
|---|---|
| Editing, playback, effects, color, audio | Works. These all run on your PC. |
| Silences, loudness, beats | Work. They're made on your PC. |
| Transcripts, scene cuts, proxies | Wait in the queue as "helper offline, retrying" and try again every 30 seconds. They start on their own when the helper is back. |
| Clips that need proxies | Play from the originals, dropping frames, until the proxies are made. |
| Proxies and analysis already made | Work. They're on your PC. |
| Footage search | Searches you've run before still work. New on-screen searches return nothing (no error). Search by what's said works for anything already transcribed. |
| Indexing new footage | Fails with "helper worker did not start". Run it again when the helper is up. |
| Enhance Speech, Isolate Voice | The clip plays its original audio and shows as rendering until the helper catches up. |
| Speech Generator | Fails with "setting up the Speech Generator failed". |
| Reframe | Works for clips already analyzed. New clips fail with "can't start ssh" or "helper command failed". |
| AI masks | Fail with "lost the helper". |
| Stabilize | The clip plays without stabilizing until the analysis lands. |
| Ask AI | Works. Claude has silences, beats and loudness, but no transcript or scene cuts for footage imported while the helper was off, so it says so rather than guess. |
| Export | Fails with "the render helper (10.0.0.9) isn't answering". Use **Export here (full power)** to render on your PC. |

Nothing heavy falls back to your PC's CPU by itself. That's on purpose: a transcript or an index running locally would make the editor crawl. Queued analysis picks up on its own when the helper's back. Search indexing, reframe and masks need starting again.

### Getting it back

1. Check it's on and plugged into the network.
2. From Git Bash: `ssh -i ~/.ssh/render_helper baron@10.0.0.9 echo ok`. If that hangs, it's the network or the box. If it says no matching key exchange, you're using Windows' ssh instead of Git's.
3. If it connects but jobs fail, see `Troubleshooting.md`.

## Setting it up or updating it

Razor's helper tools are installed with:

```bash
bash helper/deploy.sh
```

That builds and copies `razor-cli` to `~/razor/bin/`, uploads the job scripts, and renders a test project to prove the install works. Razor also re-uploads its helper scripts on its own when they change.

Footage search needs a one-time model setup on the helper:

```bash
bash ~/razor/vsearch/setup.sh
```

### razor-cli

`razor-cli` is the helper's half of Razor. You don't normally run it yourself, but it's useful for checking the box:

| Command | What it does |
|---|---|
| `razor-cli info` | Lists the GPUs it can see, which one it'd use, FFmpeg's encoders, and free RAM. |
| `razor-cli test-frame out.png` | Draws a test pattern on the GPU and checks it pixel by pixel. |
| `razor-cli bench` | Renders frames as fast as it can and reports fps. |
| `razor-cli demo out.razorproj` | Writes a small test project with known colors. |
| `razor-cli render-frame project.razorproj 3.0 out.png` | Renders one frame of a project. |
| `razor-cli export job.json` | Runs an export job. |
| `razor-cli analyze <kind> <media>` | Runs one analysis (transcript, silences, scenes, beats, loudness, waveform, thumbnails, stabilize, color_stats, subject). |

It prints one JSON line per event and exits 0 when done, 1 on an error, 2 on a bad command line and 3 when that feature isn't in this build. It always picks a real GPU. It never falls back to software rendering unless you pass `--adapter cpu`.
