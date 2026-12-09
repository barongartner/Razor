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
| Proxies | After import, for anything that isn't 8-bit H.264 at 1080p or smaller | 540p H.264 copies for smooth playback, in `F:\Space\Razor\Proxies` |
| Transcripts | After import, for anything with sound | Word-by-word text with times (faster-whisper). Feeds captions, text-based editing, transcript search and Ask AI |
| Silences, scenes, beats, loudness | After import | What "cut the dead air", scene detection, beat cuts and normalize work from |
| Search indexing | After import | Lets you search footage by what's on screen. Samples a frame every 2 seconds |
| Reframe detection | When you auto reframe | Finds people in each shot so the vertical crop follows them |
| AI masks | When you mask a person or object | A matte for every frame of the clip |
| Stabilize | When you add Stabilize | The camera path the effect smooths |
| Optical flow | When you pick Optical Flow frame blending | Smooth in-between frames for slow motion |
| Exports | Every export, unless you pick full power | The finished MP4, copied back to your PC |

Things the helper does **not** do: playback, the timeline, scrubbing, color scopes, live audio effects and the Ask AI conversation. Those run on your PC.

## One job at a time

The helper has 4 GB of RAM, so it runs **one heavy job at a time**. Jobs wait their turn on a lock (`~/razor-helper.lock`). Reframe also waits until there's at least 700 MB free. While a job waits you'll see something like "waiting for the helper (another job is running)" or "waiting for free RAM on the helper". That's normal. It isn't stuck.

Razor only sends files the helper needs, and remaps your Windows paths to the helper's copies. If a file the job needs is missing on the helper, the job stops before it starts rendering and tells you which file.

## Where things are kept

- On your PC: `F:\Space\Razor\Cache` holds search indexes, reframe results and AI masks. `F:\Space\Razor\Proxies` holds proxies.
- On the helper: `~/razor/` holds Razor's tools and scripts, and `~/jobs/` holds working folders. Reframe media is cleaned up after 14 days and mask job folders after 7.

Results are cached. A search index is tied to the file (its path and size), so it's shared between projects. Once reframe detection has run for a clip, re-running reframe doesn't need the helper.

## When the helper is off

Everything you've already got keeps working. The editor itself never needs the helper.

| Feature | Helper off |
|---|---|
| Editing, playback, effects, color, audio | Works. These all run on your PC. |
| Clips that need proxies | Play from the originals, dropping frames, until the helper is back and makes the proxies. |
| Proxies and analysis already made | Work. They're on your PC. |
| Footage search | Searches you've run before still work. New on-screen searches return nothing (no error). Search by what's said still works. |
| Indexing new footage | Fails with "helper worker did not start". Run it again when the helper is up. |
| Reframe | Works for clips already analyzed. New clips fail with "can't start ssh" or "helper command failed". |
| AI masks | Fail with "lost the helper". |
| Stabilize | The clip plays without stabilizing until the analysis lands. |
| Ask AI | Works, but Claude has no transcript, silences or beats for footage imported while the helper was off. Cuts that need them will be rougher or refused. |
| Export | Use **Export here (full power)** to render on your PC. That uses the R7's hardware encoder, or x264 if FreeCast already holds it. |

Nothing heavy falls back to your PC's CPU by itself. That's on purpose: a transcript or an index running locally would make the editor crawl. When the helper's back, start the job again.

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
| `razor-cli demo out.razor` | Writes a small test project with known colors. |
| `razor-cli render-frame project.razor 3.0 out.png` | Renders one frame of a project. |
| `razor-cli export job.json` | Runs an export job. |
| `razor-cli analyze <kind> <media>` | Runs one analysis (transcript, silences, scenes, beats, loudness, waveform, thumbnails, stabilize, color_stats, subject). |

It prints one JSON line per event and exits 0 when done, 1 on an error, 2 on a bad command line and 3 when that feature isn't in this build. It always picks a real GPU. It never falls back to software rendering unless you pass `--adapter cpu`.
