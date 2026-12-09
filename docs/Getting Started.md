# Getting Started

Razor is a video editor for your PC. It works like Premiere, with Premiere's shortcuts, and it has an Ask AI box where Claude can edit the timeline for you. This page takes you from install to a finished Instagram Reel.

## A note on these docs

Razor is still being built. The edit engine, effects, audio, import and the render helper are done and tested, and these docs describe what they actually do. The app's window is still being written, so **anything about the UI is subject to change**: page and panel names, where buttons sit, menu wording, the export dialog, and any shortcut beyond the core Premiere set in `Shortcuts.md`. That warning covers every page in this folder, so the other pages don't repeat it.

## What's in this folder

| Page | Read it for |
|---|---|
| Getting Started.md | This page. Install, import, first edit, first export. |
| The Interface.md | Pages, menus, Help search, and moving panels around. |
| The Cut Page.md | The fast way to cut a sequence together. |
| Editing.md | Every tool and edit, with diagrams, plus templates, voiceover and smart edits. |
| Media and Projects.md | Bins, keywords, search, auditions, keeping projects safe, the project manager, Premiere import. |
| Exporting.md | Presets, custom settings, the queue and how exports are checked. |
| Effects, Color and Audio.md | Every effect, transition, generator, color tool and audio effect, with every setting. |
| Ask AI.md | What Claude can do on your timeline, and prompts that work. |
| The Render Helper.md | What runs on the laundry-room box and what to do when it's off. |
| Shortcuts.md | The full keyboard reference. |
| Troubleshooting.md | When something doesn't play, link, connect or answer. |

## Install

Razor ships as one portable folder: `Razor.exe`, the FFmpeg DLLs it uses, and two scripts. There's no admin prompt and nothing goes on C:.

1. Build the folder (or use one someone built for you):

   ```bash
   bash packaging/build-release.sh
   ```

   It lands in `F:\Space\Razor\Release\Razor`.

2. Install it from that folder:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File F:\Space\Razor\Release\Razor\install.ps1
   ```

That copies Razor to `F:\Space\Razor\App`, adds a Start menu shortcut, makes project files open in Razor, and lets you type `razor` in Win+R. Pass `-InstallDir` to put it somewhere else. Close Razor before you install over it: the installer refuses while it's running.

To remove it, use Apps & features, or run `uninstall.ps1` in the install folder. It removes exactly what the installer made. It never touches your projects, media or proxies.

The render helper needs its own copy of Razor's command-line tool. See `The Render Helper.md`.

## Your first project

Start Razor and make a new project. A project is one `.razorproj` file: plain JSON with your sequences, clips and settings.

Razor works hard not to lose your work:

- **Saves can't half-happen.** Razor writes a temp file, then swaps it in. The previous good save stays next to it as `<name>.razorproj.bak`.
- **Every edit is journaled.** If Razor or Windows crashes, the next launch offers to bring back every edit since your last save, listed by name ("Split", "Ask AI: tighten the intro").
- **Damaged files still open.** Razor keeps everything it can read, tells you what it left out or fixed, and opens the backup if the main file is unreadable.
- **Version history** keeps timestamped copies you can go back to.

`Troubleshooting.md` has the details.

A new sequence is **vertical: 1080x1920, 30 fps**, with two video tracks (V1, V2) and two audio tracks (A1, A2). That's already right for a Reel. If you want something else, change the canvas:

| Canvas | Shape | For |
|---|---|---|
| Vertical | 9:16 | Reels, TikTok, Shorts |
| Wide | 16:9 | YouTube |
| Square | 1:1 | Feed posts |
| Portrait | 4:5 | Instagram feed |

Changing the canvas keeps the short side, so 1080x1920 becomes 1920x1080, 1080x1080 or 1080x1350.

## Import

### From your iPhone over USB

This copies the original files off the phone, checks every byte, and puts them in your bin sorted by the day you shot them.

**Do this once on the phone:** Settings > Photos > Transfer to Mac or PC > **Keep Originals**. If it's on Automatic, the phone converts HEVC video to H.264 as it copies, and you get a worse file. Razor warns you when it sees a converted copy, and keeps it out of the project.

Then:

1. Plug the phone in, unlock it and tap **Trust**. Keep it unlocked while Razor lists the files. It shows up as "Apple iPhone" under This PC, with no drive letter. That's normal.
2. Start an import. Razor scans the phone and tells you something like "135 new, 20 already in".
3. Pick everything, a date range, or hand-pick files.
4. Let it run. You'll see Scanning, Copying, Verifying, Probing, Done.

What happens to your files:

- They land in `F:\Space\Razor\Media`, one folder per device per day, like `F:\Space\Razor\Media\Apple iPhone 2026-12-08`.
- Each file is checksummed as it copies, then read back from disk and checksummed again. A mismatch gets copied one more time. If it still doesn't match, that file fails and you're told.
- Every file gets a line in `Razor Import Manifest.jsonl` in its folder: where it came from, its checksum, codec, length and date. Run the import again anytime. Files already copied are skipped, and an interrupted import picks up where it stopped.
- In the project, you get one bin per shooting day (`2026-12-05`). Each clip gets a gray "Original" marker that records its path on the phone and its checksum.
- Videos, photos and audio come in. Live Photo motion clips and sidecar files (.AAE and the like) are left out by default, since they'd flood the bin.
- **Razor never writes to the phone.** It doesn't rename, move or delete anything there. The only files it ever deletes are its own copies (a duplicate, or one outside the dates you picked).

Cameras and Android phones work the same way. On Android, set USB to file transfer.

### From a card

Card offload clones a card or folder to one or more drives in one pass, verifies every copy by checksum, and writes a report into each destination. It can resume. Use it to back up a shoot before you format the card.

### iPhone HDR

iPhones shoot HDR (HLG or Dolby Vision) by default. Razor edits in normal SDR (Rec.709), so it converts HDR clips as they're decoded, before any effect or grade sees them. Skin and mid-tones stay put, and bright highlights roll off smoothly instead of clipping. Proxies are converted the same way.

If an HDR clip looks too dark or too flat, change the sequence's HDR settings:

- **Tone mapper:** Razor (default), BT.2390 (exact hue, deeper brights), Hable (punchier, darker mids), ACES (contrasty, warm highlights) or Clip (no roll-off).
- **HDR exposure:** brighten or darken HDR clips, up to 8 stops either way.
- **HDR reference white:** how bright paper-white is, 203 nits by default.

A single clip can override the sequence: always roll off, or always clip.

### Phone frame rates

Phones record at a variable frame rate. Razor measures each file and edits it at the nearest standard rate (29.98 becomes 29.97). Proxies keep every frame where it was, so cuts stay frame-accurate.

### From files on disk

Drag files into the bin. Razor handles what FFmpeg handles: H.264, HEVC, ProRes, DNxHR, AV1, VP9, MP4, MOV, MKV, WAV, MP3, AAC and FLAC. Stills can be PNG, JPEG, HEIC, WebP, TIFF, AVIF, JPEG XL, DPX, EXR and more. Animated GIFs play as video. Importing a file that's already in the project gives you the existing one, not a duplicate.

## Why some clips get proxies

Your PC decodes **8-bit H.264 up to 1080p** in hardware (the i7's Intel graphics first, then the R7), and nothing else. iPhone footage is usually HEVC, often 4K, sometimes 10-bit HDR. Your CPU can decode that, but not smoothly, and not three layers at once.

So Razor makes a **proxy** for any file that is:

- HEVC (no hardware decoder for it on this PC);
- ProRes, DNxHD or CineForm (heavy camera codecs);
- bigger than 1080p;
- more than 8 bits per sample;
- over 40 Mbps;
- over 60 fps.

Everything else, like 1080p H.264 from most cameras and screen recordings, plays straight from the original.

A proxy is a small 540p H.264 copy built for fast decoding (a keyframe every 12 frames, no B-frames), with the rotation already applied. Proxies:

- are made on the render helper in the background, so your PC stays free;
- live in `F:\Space\Razor\Proxies`, named like `IMG_0412 Proxy 3fa91c02.mp4`;
- are used for playback only. **Export always uses the originals.**

Sound always plays from the original, even when the picture comes from a proxy.

Until a clip's proxy is ready, Razor plays the original and drops frames if it has to. When the proxy lands, playback switches over by itself. Turn proxies off to always see the originals.

## Your first edit

The quickest start is the Cut page (Shift+2): play through every clip as one strip with Source Tape, mark in and out, and press F9 to drop each bit in. See `The Cut Page.md`. The steps below are the classic way, on the Edit page (Shift+3).

1. **Look at a clip.** Double-click it in the bin to open it in the source monitor. Press Space to play, or use J, K and L (L plays forward, press it again for faster; J goes backward; K stops).
2. **Mark the part you want.** Press I at the start and O at the end.
3. **Put it on the timeline.** Press `.` (period) to overwrite at the playhead, or `,` (comma) to insert and push everything after it to the right.
4. **Cut.** Park the playhead and press Ctrl+K to split there.
5. **Remove the bad bit.** Select it and press Shift+Delete. That deletes it and closes the gap.
6. **Tighten a cut.** Park on the frame where the clip should start and press Q. Q trims the clip's start to the playhead and pulls everything after it left. W does the same for the clip's end.
7. **Undo anything** with Ctrl+Z.

That's most of editing. `Editing.md` covers the rest. Or type "cut the dead air" into Ask AI and see what Claude does: one Ctrl+Z puts it all back.

## Export to an Instagram Reel

1. Check the sequence is Vertical (File > Project Settings > 9:16 Vertical).
2. Set in and out marks if you want only part of it, and set Range to In to Out.
3. Go to the Export page (Ctrl+M) and pick **Instagram Reel 1080x1920**: MP4, H.264, 1080x1920, high quality capped at 20 Mbps.
4. Check the file name and folder at the bottom. By default it's named after the sequence and goes in your Videos folder's NEW folder.
5. Press **Queue on Helper**.

The render helper renders with the same code as your preview and copies the MP4 back. Your PC stays usable while it works. When the queue says **Done, checked**, Razor has opened the file and compared frames with the preview, because a broken file can still "finish" without an error.

Pick **This PC (full power)** under Render on to export here instead, for example when the helper is off.

`Exporting.md` covers every preset and setting.

### Loudness

Social apps play everything at about -14 LUFS. Turn on **Normalize to -14 LUFS** in the export's audio settings, or the app turns you down (or your quiet video sounds weak next to everything else). The peak limit keeps the loudest moments under -1 dB.
