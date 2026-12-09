# Razor - QA pass (cloud/qa, 2026-12-09)

Built `razor-app` on Linux (FFmpeg 6.1 system libs, llvmpipe Vulkan, Xvfb, PulseAudio null sink) and drove the real `Razor` binary two ways: the scripted shot mode (`RAZOR_SHOT_DO` steps added in `wire/script.rs`, with `state:` dumps and mid-run `snap:` screenshots) and xdotool mouse and keyboard on a held window (`RAZOR_SHOT_HOLD` plus `RAZOR_SHOT_TRACE`, which prints the timeline on every project change). Every screenshot was read.

Test footage, made with ffmpeg: `iphone.mov` (1920x1080 H.264 stored, display rotation 90, so 1080x1920 portrait, 30 fps, AAC), `hevc4k.mp4` (3840x2160 HEVC hvc1, 6 s), `talk.mp4` (1920x1080 25 fps, speech-like gated pink noise with pauses), `music.mp3` (120 bpm kick plus tone, 20.04 s), `still.png` (1920x1080).

Status: **works**, **broken**, **missing** (no UI to reach it), **untested** (this container can't exercise it; reason given). "Fixed" means it was broken at the start of the pass and works after a commit on this branch.

## Project and media

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Projects: new, open, save, autosave, version history | Core | partial: save/open works, version history missing | `save:` wrote proj1.razor; reopening it with RAZOR_SHOT_PROJECT restored cuts, marker and frame-exact times. Autosave writes 10 versions every 120 s but nothing in the UI lists or restores them. Save As / Open dialogs (rfd) can't open in this container. |
| Media bin: import by drag and drop, bins, list and thumbnail views, search | Core | works (fixed) | 5 files imported and placed; "ip" filters to 1 of 5; grid view shows thumbnails and durations; bin item dragged to V2 at 30 s made a linked V2/A2 clip. Fixed: grid view's size slider drew over the search box. Window drop not tested (no file manager in Xvfb). |
| Labels, colors, ratings (favorite / reject), notes on clips | Core | works | Star in the bin footer made a "Rating" undo step; clip right-click has Label submenu; Notes field present. |
| Formats through FFmpeg (H.264, HEVC, ProRes, ...) | Core | works for what was tried | H.264 MOV and MP4, HEVC 4K, MP3, PNG all probe, decode and draw on the program monitor. ProRes, DNxHR, AV1, VP9, MKV, WAV, FLAC not tried. |
| iPhone rotation read from metadata on import | Core | works | Bin shows "1080x1920 rotated 270" for the rotation-90 file; source and program frames match ffmpeg's own autorotate frame pixel for pixel in orientation; export keeps it. |
| Proxies made on the helper for HEVC and 4K, with toggle | Core | untested | Helper 10.0.0.9 unreachable from the cloud box ("helper jobs are skipped"). |
| Relink missing media | Core | untested | Code path exists in the bin; no offline media made in this pass. |
| iPhone and camera import over USB | Core | untested | No device. |
| Card offload | Next | untested | No card. |
| Project manager | Next | untested | Not reachable from the app UI in this branch (razor-manage crate). |
| Background analysis on the helper | Core | untested | 16 analysis jobs queued on import; helper unreachable. |
| Smart bins | Next | works | Video, Audio, Stills, Favorites, Rejects, Offline listed; search offers "Save search as smart bin". |
| Search footage by what's said (transcript search) | Next | untested | Needs helper transcripts. |

## Editing

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Source and program monitor, mark in and out | Core | works (fixed) | Double-click opens a clip in Source; I/O on both monitors set marks; GoToIn/Out move. Fixed: source marks weren't undoable (Undo in Source undid a timeline edit) and were lost on reopening the clip. |
| Undo/redo of in and out marks | Core | works (fixed) | Sequence marks: Undo, Undo, Redo, Redo restored 2.000/4.033 exactly. Source marks now undo, redo and persist in the project. |
| Timeline with any number of video and audio tracks | Core | works | Sequence menu Add Video/Audio Track; Type tool put a title on V2. |
| Track targeting, lock, mute, solo, hide | Core | works (fixed) | Fixed: the track name area sat over the header buttons and ate every click. Now lock (drag on locked V1 changes nothing), eye, M and S toggle and undo. |
| Insert, overwrite, append, replace, three-point editing | Core | partial (fixed) | `,` and `.` insert/overwrite at the sequence in or playhead. Fixed: three-point edits ignored the sequence out (clip ran past it); now the marked range sets the length, out-only backtimes. Append and Replace have no UI. |
| Tools: Selection, Track Select, Razor, Ripple, Roll, Slip, Slide, Rate Stretch, Hand, Zoom, Text | Core | works (fixed) | All driven with real mouse drags: ripple head +1 s shifted later clips; roll moved a cut 15.1 to 16.1; slip moved src in 1.0 to 1.5; slide +1 s; razor cut; track select took everything after 20 s; hand scrolled; zoom zoomed; T made a title. Fixed: Rate Stretch on a linked clip stretched only the video (audio stayed 6 s, video went to 9 s). |
| Ripple delete, lift, extract, close gaps | Core | works | State dumps after each show the expected positions and source ins; each undoes. |
| Snapping, linked audio and video, grouping | Core | partial | Snapping (cut landed on 15.1, slide on 1.033) and linked moves work; Link/Unlink in the clip menu. Grouping has no UI. |
| Markers with colors, notes, chapter markers | Core | works | Add Marker at 10 s and 20 s, Next Marker from 0 lands on 10 s, Clear Marker removes it and Undo brings it back; ruler context menu has Edit Marker and Marker Color. |
| Undo and redo, copy and paste, paste attributes | Core | works | Copy then Paste at 26 s overwrote correctly; Paste Attributes in Edit menu and clip menu. |
| J/K/L shuttle, frame step, Premiere shortcuts, custom shortcuts | Core | works (fixed) | Program: L to 1x, L again 2x, K stops, J reverses. Fixed: in Source, J rewound the program instead of the source, and L only played 1x. Shortcut editor in Edit and Help menus. |
| Playback start, stop, loop, replay at the end | Core | works (fixed) | Space at the sequence end restarts from 0; loop with in/out cycled 2.0 to 3.0 for 2.5 s. Fixed: Space at the end of a source clip did nothing. |
| Several sequences open in tabs | Core | missing | One "Sequence 1" tab; no New Sequence command. |
| Nested sequences | Core | missing | No Nest command in menus or clip menu (ops exist in razor-core). |
| Adjustment layers | Core | missing | Not in the effects browser (search "adj" finds only Transform). |
| Speed and duration, reverse, freeze frame | Core | partial | Speed / Duration dialog with Reverse and Ripple opens; inspector has Speed and Reverse. Freeze frame has no UI. |
| Speed ramps | Next | untested | Not looked at. |
| Text-based editing, scene edit detection, sync by waveform | Next | untested | Need helper analysis. |
| Multicam editing | Next | untested | Multicam panel exists in Window > Panels; no multicam clip made. |

## Effects, graphics and titles

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Inspector: position, scale, rotation, anchor, crop, opacity, blend modes | Core | works | All rows present for a video clip; dragging a value is one undo step ("Change Blurriness"). |
| Keyframes on every parameter, with ease and Bezier | Core | works (basic) | Stopwatch on, move 1 s, change value: keyframe diamond set, prev arrow lit. Ease/Bezier curves not tried. cloud/gap-captions: clips now draw the keys of one parameter (clip menu Show Keyframes picks it); a real mouse drag moved a Scale key 8 s to 7 s as one "Move Keyframe" step. |
| Transitions | Core | works | Ctrl+D at a cut adds a centered dissolve; frame at the cut is a 50/50 blend. Without a tail handle the last frame repeats. |
| Effects: blurs, sharpen, vignette, glow, noise, mosaic, mirror, lens distortion | Core | works (fixed) | 18 video effects listed. Gaussian Blur at 55 px visibly blurs the preview. Fixed: effect rows ignored clicks and double-clicks (only drag worked). |
| Generators: solid, gradient, bars, noise | Core | works | Generators section in the browser (Color Matte found by "solid"). |
| Titles: font, size, color, stroke, shadow, background box, alignment | Core | works | New Title at playhead renders "Title" on the program monitor; inspector has every listed control. Right edge of the title inspector clips at a 760 px panel. |
| Title animations and saved title styles | Core | works (present) | Animate In dropdown and Saved Styles row present; animations not played back. |
| Shapes: rectangle, ellipse, line | Core | works (cloud/gap-captions) | Effects browser > Generators lists Rectangle, Ellipse, Line; each drops as a shape item with fill, stroke, corner radius and Transform in the Inspector. A rounded red rectangle with white stroke, a blue ellipse with yellow stroke and a green line showed on the program monitor and in an exported MP4 frame. |
| Captions: auto from transcript, styling, SRT import/export, burned in | Core | works except auto (cloud/gap-captions) | File > Import > Captions read a 3-cue SRT into a new track; File > Export > Captions wrote SRT (same as the source but for a trailing blank line) and VTT. Caption tracks now have timeline lanes: with xdotool, click, body drag (+2 s), edge trim (snapped to the next cue), double-click edit, double-click add, Delete and Ctrl+Z all worked, each one undo step. Auto still needs a transcript (helper). |
| Shape masks, chroma key, stabilization | Next | untested | Keying category exists in the browser; not applied. |

## Color

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Basic correction | Core | works | "+ Basic Correction" adds it; Exposure +2 visibly brightens the program monitor. |
| Color wheels | Core | works (present) | Window > Panels > Wheels; not exercised beyond opening. |
| Curves | Core | works (present) | Window > Panels > Curves; not exercised. |
| LUTs (.cube), creative looks | Core | works (fixed) | Looks row on the Color page. Fixed: the first click on a look added the looks effect set to None. LUT folder defaults to F:\Space\Razor\LUTs; not tried. |
| Scopes: waveform, vectorscope, RGB parade, histogram | Core | works | Live waveform of the program frame on the Color page; all four tabs present. |
| Before and after split view | Core | missing | No compare or split control found. |
| Vignette | Core | works (present) | "+ Vignette" on the Color page. |
| HSL qualifier, match color, auto color | Next | works (present) | Buttons on the Color page; not exercised. |
| iPhone HDR tone mapping | Core | untested | No HDR clip made. |

## Audio

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Waveforms on clips | Core | works | Talk shows bursts and gaps, music shows the beat. |
| Clip volume with keyframes, pan, fades | Core | untested | Not looked at in the inspector for audio clips. |
| Track mixer with meters, mute, solo, volume, pan, master | Core | partial | Mixer strips, pan knobs, M/S, faders, master and LUFS block render. Meters stayed empty during playback here: the audio clock never locked through ALSA-to-Pulse in this container (playback fell back to the wall clock), so meters can't be judged; check on the real PC. |
| Audio effects: EQ, compressor, limiter, gate | Core | works (present) | "+ Effect" on each strip; not applied. |
| Noise removal | Core | untested | |
| Loudness meter and normalize | Core | partial | LUFS panel with Target -14 and Reset; values didn't update here (see meters). |
| Auto ducking | Core | missing | Only reachable by asking Claude; no button. |
| Voiceover recording | Core | missing | No record control. |
| Beat detection, speech generator, enhance, reverb | Next | untested | Need helper. |

## Export

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Presets | Core | works | YouTube 1080p/4K, Instagram Reel, TikTok, Square, 4:5, ProRes, H.265, AV1, WAV/MP3/AAC, PNG still/sequence, GIF. |
| H.264 / HEVC / ProRes / AV1 in MP4, MOV, MKV | Core | works (H.264 MP4 checked) | instagram_reel export: h264 1080x1920 30 fps, AAC, 20.000 s; frames at 2 s and 9 s match the timeline (rotation kept, talk at its 1 s frame). |
| Export on the helper or here | Core | works (here) | "This PC (full power)" path ran; helper unreachable. |
| Export queue | Core | works | Job queued and finished ("Done"); queue list on the Export page. |
| Export captions SRT, stills PNG, EDL, FCPXML, OTIO | Core | works (cloud/gap-captions) | File > Export > Timeline: EDL, FCPXML, Final Cut XML, OTIO; File > Import > Timeline reads them back as a new sequence. A cut, two-clip project came back with the same cuts and source ins from all four, and a second export of each import matched the first except for the sequence name. Result toast lists what a format couldn't carry (EDL: captions). |
| Every export checked against the preview | Core | untested | |
| Render previews, smart rendering | Next | untested | |

## Ask AI

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Ask AI panel and tools | Core | works (self-test) | Panel shows "claude new session - ready". RAZOR_SHOT_AI: get_project, split at 3 s, look (54 KB JPEG) through the real tool server; one undo step "Ask AI: self-test". No claude CLI here, so no real chat. |

## Interface

| Feature | Tier | Status | Evidence |
|---|---|---|---|
| Pages: Media, Edit, Color, Audio, Export | Core | works | All five pages render with their layouts; Shift+1..5. |
| Cut page | (asked) | missing | No Cut page in this branch. |
| Menus | (asked) | works (fixed) | File, Edit, Clip, Sequence, Marker, Window, Help open and run. Fixed: every checkmark (Snap, Linked, current page, canvas) showed as an empty box. |
| Help search | (asked) | missing | Help has only Keyboard Shortcuts and About. |
| Dockable, resizable panels and saved workspaces | Core | partial | Dragging the Markers tab out made a floating panel; Reset Page Layout exists. No named saved workspaces. |
| Flat dark theme | Core | works | Matches Design.md tokens by eye. |
| Opens in under a second, 60 fps timeline | Core | untested | Software GPU here (UI 1 to 2 ms per frame reported). |

## Other things found

- Timeline zoom changes when switching pages (Edit page showed 0 to 30 s after coming back from Color).
- The app reopens on the last page used (Export), which surprised me once; probably intended.
- Export output defaults to a relative "./Sequence 1.mp4".
- The source monitor clock isn't frame-snapped (stops at 2.416 s), so source marks can land between frames.
