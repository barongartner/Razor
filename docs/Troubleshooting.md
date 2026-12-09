# Troubleshooting

Find the symptom, then work down the list.

## Offline media and relinking

**What you see:** a clip shows the offline slate instead of picture, and the file is marked offline in the bin.

**Why:** Razor can't find the original file and there's no finished proxy to show instead. Usually the file was moved, renamed, or its drive isn't plugged in.

**Fix it:**

1. If it's a drive, plug it in. If the drive letter changed, fix the letter in Disk Management, or relink.
2. **Relink one file:** point Razor at the file's new location.
3. **Relink a whole folder:** if you moved a folder (say `E:\Shoot` to `F:\Space\Razor\Media\Shoot`), relink the old folder to the new one. Every file under it relinks at once. Case and slash direction don't matter.

Razor checks the new file before it accepts it:

- It has to be long enough for every clip that uses it.
- If video clips use it, it has to have picture.
- Audio clips need an audio stream in the same position.

If you relink to a file of a different length, its proxy is thrown away and made again. Files that are an angle of a multicam clip can't be relinked. Rebuild the multicam instead.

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

## GPU notes for the R7

Your R7 (Bonaire, 2 GB) is on a driver frozen at Adrenalin 22.6.1. It runs the UI and the preview, and that's all Razor asks of it.

- **Keep the driver where it is.** Razor is built and tested against it.
- **2 GB of video memory is tight.** Razor keeps up to 768 MB of decoded frames on the card. If other apps (FreeCast, games, a browser with video) hold a lot of it, playback gets choppier. Close them for a heavy edit.
- **Window doesn't open, or opens black:** Razor picks DX12 or Vulkan. If one misbehaves on this driver, try the other.
- **Export here (full power)** uses the R7's H.264 encoder (AMF). Only one program can hold it. If FreeCast's replay buffer has it, Razor quietly uses x264 instead, because two sessions on it stall each other. That's slower but the result is the same quality.
- Heavy work (proxies, transcripts, stabilize, slow motion, exports) never runs on your GPU unless you pick full power. It goes to the helper.

## Helper unreachable

**What you see:** jobs sit at "waiting", or fail with "can't start ssh", "helper command failed", "helper worker did not start" or "lost the helper".

1. **Is it just busy?** "Waiting for the helper (another job is running)" and "waiting for free RAM on the helper" mean it's working through a queue. It runs one job at a time. Give it time.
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

1. **Are you signed in to Claude?** Ask AI uses your own Claude login. Open a terminal and run `claude` once. If it asks you to log in, do that, then try again.
2. **Out of usage?** Ask AI counts toward your plan's limits. Long sessions where Claude looks at lots of frames use them up faster. If you've hit the limit, wait for it to reset.
3. **Stuck mid-run?** Press Stop. Anything it had done for that message rolls back as one step. Then ask again, more specifically.
4. **It answers but can't do the thing:** Claude may be missing the analysis it needs. "Cut the dead air" needs silences or a transcript, "on the beat" needs beats, and footage search needs an index. Those come from the render helper. If the helper was off when you imported, they're not there yet.
5. **It did the wrong thing:** Ctrl+Z once undoes the whole message. Say what was wrong, it remembers the conversation.
6. **Still nothing:** restart Razor. Each project keeps its own conversation, so it carries on where it was.

## Audio problems

- **No sound:** check the track isn't muted and another track isn't soloed. Razor plays through the Windows default output device and follows it when you change it. "no output device" means Windows has none enabled.
- **No sound while shuttling fast:** sound plays up to 8x, then goes quiet on purpose.
- **Voiceover won't record:** "no input device" means Windows sees no microphone. Check it's plugged in and allowed under Windows privacy settings for microphone access.
- **Export is quieter than expected after normalize:** the normalize stops short of the target rather than push peaks over -1 dB. Add a limiter on the master and normalize again.

## Interchange files

- **"can't tell what kind of timeline ... is":** the file isn't EDL, FCPXML, Premiere XML or OTIO. Re-export it from the other app.
- **Imported timeline has offline clips:** Razor searches the file's own folder and a few folders deep. Relink the rest as above.
- **Exported timeline looks simpler than Razor's:** other editors can't read everything. Keyframed transform, opacity and volume go out as their first value. Effects other than those don't go out. Nested sequences are flattened. Captions go as a separate SRT or WebVTT.

## Broken LUT

A missing or broken `.cube` file shows the clip ungraded rather than wrong. Fix or replace the file. Razor rechecks it every second and reloads it when it changes.
