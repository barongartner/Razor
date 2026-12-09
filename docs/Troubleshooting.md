# Troubleshooting

Find the symptom, then work down the list.

**Help > About Razor** shows your Razor version, the GPU it's using, the fonts it found, and where your settings and autosaves are. Start there when something's off.

## Razor crashed, or a project won't open

- **After a crash:** start Razor again. It offers to bring back every edit since your last save, listed by name. Say yes. If you say no, those edits are gone.
- **"The project file couldn't be read, so its backup was opened."** The main file was damaged and Razor opened `<name>.razorproj.bak`, your previous save. Check your last few edits and save.
- **"The file was damaged: it breaks at byte ..."** Razor kept everything before the damage. The message lists what was left out. Look through the sequence, then save to write a clean file. If you'd rather go back, open an autosave (the folder is in About Razor).
- **"This project is from a newer Razor. It's open read-only."** Someone saved it with a newer version. Update Razor to edit it. Razor won't save over it, so nothing gets lost.
- **"Fixed: ..." lines** mean Razor repaired something on open: overlapping clips, duplicate ids, impossible times. Usually nothing to do.
- **Save fails or is slow:** antivirus, Windows search or a backup tool can lock the file for a moment. Razor retries for a few seconds and leaves the file as it was if it can't. Save again. If it keeps failing, save to another folder.

## Offline media and relinking

**What you see:** a clip shows the offline slate instead of picture, and the file is marked offline in the bin.

**Why:** Razor can't find the original file and there's no finished proxy to show instead. Usually the file was moved, renamed, or its drive isn't plugged in.

A file also counts as missing if its size changed since import, because then it's not the same file anymore.

**Fix it:**

1. If it's a drive, plug it in. If the drive letter changed, fix the letter in Disk Management, or relink.
2. **Relink with search:** pick a folder (or a whole drive) and Razor searches it, scoring what it finds by name, size and folder names. A clear match is picked for you. Otherwise you choose. Turn on matching other extensions if the file was converted (say `.MOV` to `.mp4`).
3. **Relink one file:** point Razor at the file's new location.
4. **Relink a whole folder:** if you moved a folder (say `E:\Shoot` to `F:\Space\Razor\Media\Shoot`), relink the old folder to the new one. Every file under it relinks at once. Case and slash direction don't matter.

Razor checks the new file before it accepts it:

- It has to be long enough for every clip that uses it.
- If video clips use it, it has to have picture.
- Audio clips need an audio stream in the same position.

Relink errors and what they mean:

| Message | Meaning |
|---|---|
| "the new file is shorter than the edit needs" | Your clips use more of the file than the new one has. Pick the right file. |
| "the new file has no picture and clips use it" | You picked an audio file for a video. |
| "the new file is missing a sound stream clips use" | The new file has fewer audio tracks. |
| "relink multicam angles by rebuilding the multicam" | Angles can't be relinked one by one. Rebuild the multicam. |

If you relink to a file of a different length, its proxy is thrown away and made again.

**If the proxy exists but the original is gone,** Razor plays the proxy even with proxies switched off, so you can keep cutting. You still need the original to export.

**Can't delete a file from the bin?** Razor won't remove media that clips still use, or that a multicam uses. Delete the clips first, or choose to remove the clips with it (that leaves gaps).

## HEVC playback

**What you see:** iPhone clips stutter, drop frames or lag when you scrub.

**Why:** your R7 can only decode 8-bit H.264 up to 1080p in hardware. iPhone HEVC, 10-bit HDR and 4K all go through the CPU, which can't keep up. Proxies fix this.

1. **Check the proxy is done.** Proxies are made on the render helper after import. Until one finishes, the original plays and drops frames. That's expected.
2. **Check proxies are on.** If proxies are switched off, you always get the originals.
3. **Is the helper up?** No helper, no new proxies. See `The Render Helper.md`.
4. **Heavy stacks:** three layers of effects can be more than the R7 can draw live. Sections that drop frames get a red bar over the timeline. Render previews for them: those sections then play from a rendered file and the bar turns green. Previews render while playback is stopped and survive restarts.
5. While playing or scrubbing, Razor shows a half-resolution preview to stay smooth. It snaps to full resolution when you stop. That's not a quality problem with your footage.

**Clips came in as H.264 but you shot HEVC?** The phone converted them on the way out. Set Settings > Photos > Transfer to Mac or PC to **Keep Originals** and import again. Razor flags converted copies and keeps them out of the project.

**"FFmpeg can't open it" on import:** the copy matches the phone byte for byte, so the original on the phone is like that too. Try exporting that clip from the Photos app on the phone.

## iPhone import problems

| Message | Do this |
|---|---|
| "The iPhone shows no storage." | Unlock it, tap Trust, and keep it unlocked while it lists. |
| "no device called ... under This PC" | Unplug, plug back in, unlock, tap Trust. Try another cable or port. |
| "can't find ... (unplugged or locked?)" | The phone locked or disconnected mid-import. Unlock it and run the import again. |
| "Keep the iPhone unlocked and plugged in, then run the import again" | Three files failed in a row. Run it again: it picks up where it stopped. |
| "copied twice and it didn't match either time" | The cable or port is flaky. Change both and re-run. |
| A file was "checked by size and opened, not checksummed" | The phone wouldn't hand Razor a stream for it, so Windows copied it. It opened fine, so it's almost certainly good. |

On Android or a camera, "shows no storage" means USB is set to charging. Set it to file transfer.

## Exports that fail

| Message | Do this |
|---|---|
| "the render helper (10.0.0.9) isn't answering: start it, or pick This PC to render here" | Check the helper (below), or set Render on to This PC. |
| "... is offline (...)" | A file the sequence uses is missing. Relink it, then export again. |
| "export written but failed verification: ..." | The file was made but doesn't match the preview. The reason says what's wrong. Export again. If it repeats, try another preset or This PC, and keep the file to look at. |
| "frame N at T: PSNR X dB, below 30.0" | That frame doesn't look like the preview. Look at that moment in the export. |
| "Can't export: <codec> can't go in <format>" | Pick a codec the format allows. Razor only lists ones that fit, so this means a saved preset is out of date. |
| "FreeCast is running and may hold the AMF session; encoded with x264 instead" | Not an error. The file is fine, just encoded the slower way. |
| "the export range is empty" | Your in and out marks are the same, or Range is In to Out with no marks set. |
| "copying ... back failed" or "the file copied back from the helper is wrong" | The network dropped mid-copy. Export again. |

## GPU notes for the R7

Your R7 (Bonaire, 2 GB) is on a driver frozen at Adrenalin 22.6.1. It runs the UI and the preview, and that's all Razor asks of it.

- **Keep the driver where it is.** Razor is built and tested against it.
- **2 GB of video memory is tight.** Razor keeps up to 768 MB of decoded frames on the card. If other apps (FreeCast, games, a browser with video) hold a lot of it, playback gets choppier. Close them for a heavy edit.
- **Window doesn't open, or opens black:** Razor picks DX12 or Vulkan. If one misbehaves on this driver, try the other.
- **No effects, titles or transitions in the viewer, only one clip:** Razor couldn't use the GPU and fell back to a basic CPU preview that shows just the top clip. Check About Razor for the GPU it found, and restart Razor. Exports on the helper aren't affected.
- **H.264 decoding** uses the i7's Intel graphics first, which leaves the R7 free for drawing. If that fails, Razor quietly uses the R7, then software.
- **Export here (full power)** uses the R7's H.264 encoder (AMF). Only one program can hold it. If FreeCast's replay buffer has it, Razor quietly uses x264 instead, because two sessions on it stall each other. That's slower but the result is the same quality.
- Heavy work (proxies, transcripts, stabilize, slow motion, exports) never runs on your GPU unless you pick full power. It goes to the helper.

## Helper unreachable

**What you see:** jobs sit at "waiting", or fail with "can't start ssh", "helper command failed", "helper worker did not start" or "lost the helper".

1. **Is it just busy?** "Waiting for the helper (another job is running)" and "waiting for free RAM on the helper" mean it's working through a queue. It runs one job at a time. Give it time. "Helper offline, retrying" means Razor can't reach it and will try again every 30 seconds on its own.
2. **Is it on?** Check the box in the laundry room and its network cable.
3. **Can you reach it?** From Git Bash: `ssh -i ~/.ssh/render_helper baron@10.0.0.9 echo ok`.
   - Hangs: network or power. Razor gives up after 8 seconds.
   - "no matching key exchange method": you're using Windows' built-in ssh. Razor needs Git's ssh at `C:\Program Files\Git\usr\bin\ssh.exe`. Install Git for Windows if it's missing.
   - Permission denied: the key at `~/.ssh/render_helper` is missing or wrong.
4. **Did the address change?** Set `HOST=` in `F:\Space\Render Helper\helper.conf`.
5. **"missing on the helper: ..."** A file the job needs isn't on the helper. Razor normally sends it; re-run the job.
6. **Jobs run but fail on the GPU:** on the helper, run `~/razor/bin/razor-cli info` and `~/razor/bin/razor-cli test-frame /tmp/t.png`. If those fail, re-run `bash helper/deploy.sh` from the repo.

While it's down, keep editing. See `The Render Helper.md` for what still works and how to export locally.

## Ask AI not responding

The panel header says **Can't reach the assistant** and why. Match the message:

| Message | Do this |
|---|---|
| "can't start ...claude.exe" | Claude Code isn't installed, or isn't where Razor looks (`%USERPROFILE%\.local\bin\claude.exe`, then your PATH). Install it, then open a terminal and run `claude` once. |
| Anything about logging in | Open a terminal, run `claude`, and log in with your Claude account. Then send your message again. |
| Anything about a usage limit | You've hit your plan's limit. Ask AI uses your plan, and lots of frame looks use it faster. Wait for it to reset. |
| "Claude is still working on the last message" | Wait for it to finish, or press Stop. |
| "the claude process went away; send again to restart it" | Send your message again. |
| "claude exited before finishing" | Send again. If it repeats, start a New Chat. |

Other things to try:

1. **Stuck mid-run?** Press Stop. Anything it had done for that message rolls back as one step. Then ask again, more specifically.
2. **It answers but can't do the thing:** Claude may be missing the analysis it needs. "Cut the dead air" needs silences or a transcript, "on the beat" needs beats, and footage search needs an index. Transcripts and search come from the render helper. If the helper was off when you imported, they're not there yet. Claude will tell you what's missing.
3. **It did the wrong thing:** Ctrl+Z once undoes the whole message. Say what was wrong: it remembers the conversation.
4. **It's confused about the timeline:** start a **New Chat**.
5. **Still nothing:** restart Razor. Each project keeps its own conversation, so it carries on where it was.

## Audio problems

- **No sound:** check the track isn't muted and another track isn't soloed. Razor plays through the Windows default output device and follows it when you change it. "no output device" means Windows has none enabled.
- **No sound while shuttling fast:** sound plays up to 8x, then goes quiet on purpose.
- **Voiceover won't record:** "no input device" means Windows sees no microphone. Check it's plugged in and allowed under Windows privacy settings for microphone access.
- **Export is quieter than expected after normalize:** the normalize stops short of the target rather than push peaks over -1 dB. Add a limiter on the master and normalize again.

## Premiere projects

- **Lumetri grades are missing:** they don't come across. Redo the grade on the Color page.
- **Clips came in offline:** Razor looked where Premiere had the files, then next to the project. Relink the rest.
- **"set to 1 hour until it's probed":** Razor didn't know the file's length yet. It fixes itself once the file is probed.
- **Multicam came in as a nested sequence:** that's expected. Each angle is in it. Rebuild the multicam if you want to switch angles.
- The import report lists everything that wasn't imported or changed. Read it once after opening a big project.

## Interchange files

- **"can't tell what kind of timeline ... is":** the file isn't EDL, FCPXML, Premiere XML or OTIO. Re-export it from the other app.
- **Imported timeline has offline clips:** Razor searches the file's own folder and a few folders deep. Relink the rest as above.
- **Exported timeline looks simpler than Razor's:** other editors can't read everything. Keyframed transform, opacity and volume go out as their first value. Effects other than those don't go out. Nested sequences are flattened. Captions go as a separate SRT or WebVTT.

## Broken LUT

A missing or broken `.cube` file shows the clip ungraded rather than wrong. Fix or replace the file. Razor rechecks it every second and reloads it when it changes.
