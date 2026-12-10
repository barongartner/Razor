# Razor - QA pass (cloud/qa, 2026-12-09)

Built `razor-app` on Linux (FFmpeg 6.1 system libs, llvmpipe Vulkan, Xvfb, PulseAudio null sink) and drove the real `Razor` binary two ways: the scripted shot mode (`RAZOR_SHOT_DO` steps added in `wire/script.rs`, with `state:` dumps and mid-run `snap:` screenshots) and xdotool mouse and keyboard on a held window (`RAZOR_SHOT_HOLD` plus `RAZOR_SHOT_TRACE`, which prints the timeline on every project change). Every screenshot was read.

Test footage, made with ffmpeg: `iphone.mov` (1920x1080 H.264 stored, display rotation 90, so 1080x1920 portrait, 30 fps, AAC), `hevc4k.mp4` (3840x2160 HEVC hvc1, 6 s), `talk.mp4` (1920x1080 25 fps, speech-like gated pink noise with pauses), `music.mp3` (120 bpm kick plus tone, 20.04 s), `still.png` (1920x1080).

Status: **works**, **broken**, **missing** (no UI to reach it), **untested** (this container can't exercise it; reason given). "Fixed" means it was broken at the start of the pass and works after a commit on this branch.

## Project and media

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Projects: new, open, save, autosave, version history | Core | works (cloud/gap-misc) | `save:` wrote proj1.razorproj; reopening it with RAZOR_SHOT_PROJECT restored cuts, marker and frame-exact times. File > Revert To... lists autosaves and saved versions (every Save now also keeps a copy in Versions/) with time and a change summary ("1 clip changed", "First version"). Open Read-Only showed the ungraded first version with a Restore/Back banner and refused an edit; Back returned the project with its undo history; Restore was one undo step ("Restore Saved Version") and Undo took it back. Save As / Open dialogs (rfd) can't open in this container. | works: reel saved and reopened between five scripted phases; File > Revert To opens. Names the versions after the project's internal name ("Untitled") while the title bar shows the file name | File > New > Project on an empty root opens an Untitled project. Save As and Open dialogs can't open in Xvfb (no portal); Open now starts in Razor's Projects folder when there's no recent project (fixed) |
| Media bin: import by drag and drop, bins, list and thumbnail views, search | Core | works (fixed) | 5 files imported and placed; "ip" filters to 1 of 5; grid view shows thumbnails and durations; bin item dragged to V2 at 30 s made a linked V2/A2 clip. Fixed: grid view's size slider drew over the search box. Window drop not tested (no file manager in Xvfb). | works: 5 files into the bin with RAZOR_SHOT_IMPORT_BIN | works: 7 files dropped on the window (new `drop:` step, the real drop path) land in the bin and the first opens in Source; bin to timeline drag shows ghosts on V2/A2. Search hint no longer cut to "Search na..." (fixed). File > Import > Media can't open its dialog here |
| Labels, colors, ratings (favorite / reject), notes on clips | Core | works | Star in the bin footer made a "Rating" undo step; clip right-click has Label submenu; Notes field present. | not re-run | not re-run |
| Formats through FFmpeg (H.264, HEVC, ProRes, ...) | Core | works for what was tried | H.264 MOV and MP4, HEVC 4K, MP3, PNG all probe, decode and draw on the program monitor. ProRes, DNxHR, AV1, VP9, MKV, WAV, FLAC not tried. | works: H.264 MOV 30 fps, HEVC 4K, 25 fps H.264, MP3, PNG in one 30 fps reel | works: HEVC and H.264 MOV with display rotation, 240 fps H.264, WAV, MP3 |
| iPhone rotation read from metadata on import | Core | works | Bin shows "1080x1920 rotated 270" for the rotation-90 file; source and program frames match ffmpeg's own autorotate frame pixel for pixel in orientation; export keeps it. | works: rotation-90 MOV set the first sequence to 1080x1920 and plays upright | works: all five rotation-90 clips play upright, frame for frame with ffmpeg's autorotate |
| Proxies made on the helper for HEVC and 4K, with toggle | Core | untested | Helper 10.0.0.9 unreachable from the cloud box ("helper jobs are skipped"). | not re-run | not re-run |
| Relink missing media | Core | untested | Code path exists in the bin; no offline media made in this pass. | not re-run | not re-run |
| iPhone and camera import over USB | Core | untested | No device. | not re-run | not re-run |
| Card offload | Next | untested | No card. | not re-run | not re-run |
| Project manager | Next | untested | Not reachable from the app UI in this branch (razor-manage crate). | not re-run | not re-run |
| Background analysis on the helper | Core | untested | 16 analysis jobs queued on import; helper unreachable. | local passes work: silences, beats (120 BPM on the music), loudness, color stats | audio tagging without the helper: 5 camera clips Ambience, the song Music; the tags were an undo step on top of the import (fixed, now bookkeeping) |
| Smart bins | Next | works | Video, Audio, Stills, Favorites, Rejects, Offline listed; search offers "Save search as smart bin". | not re-run | not re-run |
| Search footage by what's said (transcript search) | Next | untested | Needs helper transcripts. | not re-run | not re-run |

## Editing

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Source and program monitor, mark in and out | Core | works (fixed) | Double-click opens a clip in Source; I/O on both monitors set marks; GoToIn/Out move. Fixed: source marks weren't undoable (Undo in Source undid a timeline edit) and were lost on reopening the clip. | fixed: both monitors drew a gamma too dark (egui 0.38 wants Rgba8Unorm native textures); now equal to the export pixel for pixel | works with real keys: L, K, I, L, K, O, period cut seven shots. After an overwrite at the end the program monitor showed the new clip's first frame (fixed: seek after the engine has the edit) |
| Undo/redo of in and out marks | Core | works (fixed) | Sequence marks: Undo, Undo, Redo, Redo restored 2.000/4.033 exactly. Source marks now undo, redo and persist in the project. | not re-run | works: Mark In, Mark Out, undo, redo, Clear In/Out/Both all undo |
| Timeline with any number of video and audio tracks | Core | works | Sequence menu Add Video/Audio Track; Type tool put a title on V2. | not re-run | not re-run |
| Track targeting, lock, mute, solo, hide | Core | works (fixed) | Fixed: the track name area sat over the header buttons and ate every click. Now lock (drag on locked V1 changes nothing), eye, M and S toggle and undo. | not re-run | not re-run |
| Insert, overwrite, append, replace, three-point editing | Core | partial (fixed) | `,` and `.` insert/overwrite at the sequence in or playhead. Fixed: three-point edits ignored the sequence out (clip ran past it); now the marked range sets the length, out-only backtimes. Append and Replace have no UI. | fixed: a 25 fps clip cut into a 30 fps sequence ended between frames and pushed every later cut off the grid; edits now land on whole frames | fixed: , and . on the Edit page left a 240 fps clip 2.917 s long (half a frame) and every later cut off the grid; the timeline now scrolls to the playhead after the edit |
| Tools: Selection, Track Select, Razor, Ripple, Roll, Slip, Slide, Rate Stretch, Hand, Zoom, Text | Core | works (fixed) | All driven with real mouse drags: ripple head +1 s shifted later clips; roll moved a cut 15.1 to 16.1; slip moved src in 1.0 to 1.5; slide +1 s; razor cut; track select took everything after 20 s; hand scrolled; zoom zoomed; T made a title. Fixed: Rate Stretch on a linked clip stretched only the video (audio stayed 6 s, video went to 9 s). | fixed: Ripple, Slip and Slide left the linked sound behind on split edits (sync slipped 0.5 to 1 s); real mouse drags now keep picture and sound together. Roll, Razor, Rate Stretch work | not re-run |
| Ripple delete, lift, extract, close gaps | Core | works | State dumps after each show the expected positions and source ins; each undoes. | not re-run | W and Q with real keys: W trimmed ice1's tail to 3.5 s, Q the next head, picture and sound together, later clips rippled |
| Snapping, linked audio and video, grouping | Core | partial | Snapping (cut landed on 15.1, slide on 1.033) and linked moves work; Link/Unlink in the clip menu. Grouping has no UI. | partial: Cut to the Beat leaves split edits where only the picture moved (sound edges stay), which the tools now respect | not re-run |
| Markers with colors, notes, chapter markers | Core | works | Add Marker at 10 s and 20 s, Next Marker from 0 lands on 10 s, Clear Marker removes it and Undo brings it back; ruler context menu has Edit Marker and Marker Color. | fixed: markers and captions after a ripple trim now move with the picture | not re-run |
| Undo and redo, copy and paste, paste attributes | Core | works | Copy then Paste at 26 s overwrote correctly; Paste Attributes in Edit menu and clip menu. | not re-run | not re-run |
| J/K/L shuttle, frame step, Premiere shortcuts, custom shortcuts | Core | works (fixed) | Program: L to 1x, L again 2x, K stops, J reverses. Fixed: in Source, J rewound the program instead of the source, and L only played 1x. Shortcut editor in Edit and Help menus. | works: test proves every default key has exactly one action and none collides with F1, Esc or the multicam 1 to 9; real keys Shift+2/3/4, M, Ctrl+Z, Ctrl+W, backtick | works with real keys in Source; typing J K L I O Q W , . into the title, caption and Ask AI fields triggered nothing |
| Playback start, stop, loop, replay at the end | Core | works (fixed) | Space at the sequence end restarts from 0; loop with in/out cycled 2.0 to 3.0 for 2.5 s. Fixed: Space at the end of a source clip did nothing. | not re-run | works: Play at the end restarts on both monitors (source restarts from 1.000 s after playing its last second) |
| Several sequences open in tabs | Core | missing | One "Sequence 1" tab; no New Sequence command. | works (menu sweep made two more) | not re-run |
| Nested sequences | Core | missing | No Nest command in menus or clip menu (ops exist in razor-core). | not re-run | not re-run |
| Adjustment layers | Core | missing | Not in the effects browser (search "adj" finds only Transform). | works: teal and orange look over the whole reel, same in preview and export | not re-run |
| Speed and duration, reverse, freeze frame | Core | partial | Speed / Duration dialog with Reverse and Ripple opens; inspector has Speed and Reverse. Freeze frame has no UI. | not re-run | Speed / Duration now has speed ramp presets (built here) |
| Speed ramps | Next | untested | Not looked at. | not re-run | built (fixed): Ctrl+R > Speed ramp: Slow motion in the middle / Ease into / Ease out of, slow speed defaulting to 12.5% for 240 fps. Export frames measured about 13% in the slow part. Fixed (cloud/qa-3-fixes): lengthening a ramped clip froze its last frame; the tail now plays on at the ramp's end speed until the media runs out, holds stay held (razor-core test) |
| Text-based editing, scene edit detection, sync by waveform | Next | untested | Need helper analysis. | not re-run | not re-run |
| Multicam editing | Next | untested | Multicam panel exists in Window > Panels; no multicam clip made. | not re-run | not re-run |

## Effects, graphics and titles

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Inspector: position, scale, rotation, anchor, crop, opacity, blend modes | Core | works | All rows present for a video clip; dragging a value is one undo step ("Change Blurriness"). | not re-run | not re-run |
| Keyframes on every parameter, with ease and Bezier | Core | works (basic) | Stopwatch on, move 1 s, change value: keyframe diamond set, prev arrow lit. Ease/Bezier curves not tried. cloud/gap-captions: clips now draw the keys of one parameter (clip menu Show Keyframes picks it); a real mouse drag moved a Scale key 8 s to 7 s as one "Move Keyframe" step. | not re-run | not re-run |
| Transitions | Core | works | Ctrl+D at a cut adds a centered dissolve; frame at the cut is a 50/50 blend. Without a tail handle the last frame repeats. | works: dissolve at 5 s is a 50/50 blend in the export | not re-run |
| Effects: blurs, sharpen, vignette, glow, noise, mosaic, mirror, lens distortion | Core | works (fixed) | 18 video effects listed. Gaussian Blur at 55 px visibly blurs the preview. Fixed: effect rows ignored clicks and double-clicks (only drag worked). | fixed: Lens Flare and every effect with a center (RGB Split, Zoom Punch, Speed Lines, Tilt Shift, Radial Blur, Mirror, Lens Distortion) used the canvas, not the picture, on letterboxed clips | not re-run |
| Generators: solid, gradient, bars, noise | Core | works | Generators section in the browser (Color Matte found by "solid"). | not re-run | not re-run |
| Titles: font, size, color, stroke, shadow, background box, alignment | Core | works | New Title at playhead renders "Title" on the program monitor; inspector has every listed control. Right edge of the title inspector clips at a 760 px panel. | works: typed MUSTANGS HOCKEY in the Inspector with real keys, one undo step. The program monitor's box marks the whole canvas, not the text; Inspector still clips on the right | works: Titles > New Title at the playhead, typed in the Inspector with real keys (one undo step), box drawn around the text now |
| Title animations and saved title styles | Core | works (present) | Animate In dropdown and Saved Styles row present; animations not played back. | not re-run | not re-run |
| Shapes: rectangle, ellipse, line | Core | works (cloud/gap-captions) | Effects browser > Generators lists Rectangle, Ellipse, Line; each drops as a shape item with fill, stroke, corner radius and Transform in the Inspector. A rounded red rectangle with white stroke, a blue ellipse with yellow stroke and a green line showed on the program monitor and in an exported MP4 frame. | not re-run | not re-run |
| Captions: auto from transcript, styling, SRT import/export, burned in | Core | works except auto (cloud/gap-captions) | File > Import > Captions read a 3-cue SRT into a new track; File > Export > Captions wrote SRT (same as the source but for a trailing blank line) and VTT. Caption tracks now have timeline lanes: with xdotool, click, body drag (+2 s), edge trim (snapped to the next cue), double-click edit, double-click add, Delete and Ctrl+Z all worked, each one undo step. Auto still needs a transcript (helper). | works: SRT import, burned into the Instagram export at the right times | works: Titles > Captions, +, Cue at Playhead, typed text, burned in and SRT alongside the export. Panel said "1 cues" (fixed) |
| Shape masks, chroma key, stabilization | Next | untested | Keying category exists in the browser; not applied. | not re-run | not re-run |

## Color

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Basic correction | Core | works | "+ Basic Correction" adds it; Exposure +2 visibly brightens the program monitor. | works | not re-run |
| Color wheels | Core | works (present) | Window > Panels > Wheels; not exercised beyond opening. | not re-run | not re-run |
| Curves | Core | works (present) | Window > Panels > Curves; not exercised. | not re-run | not re-run |
| LUTs (.cube), creative looks | Core | works (fixed) | Looks row on the Color page. Fixed: the first click on a look added the looks effect set to None. LUT folder defaults to F:\Space\Razor\LUTs; not tried. | works: Color > Apply LUT... now adds the LUT effect (was a dead entry) | fixed: Select All then Teal Orange put the look on one clip only; now every selected clip in one undo step |
| Scopes: waveform, vectorscope, RGB parade, histogram | Core | works | Live waveform of the program frame on the Color page; all four tabs present. | not re-run | not re-run |
| Before and after split view | Core | works (cloud/gap-misc) | Color page program monitor: Compare menu (Wipe, Side by Side) and Ctrl+W. With Black & White on the clip, the wipe showed color left of the divider and gray right; side by side showed both halves labelled Before and After. The before frame is rendered with every razor.color effect off and holds while playing. | works: Ctrl+W wipe on the Color page | not re-run |
| Vignette | Core | works (present) | "+ Vignette" on the Color page. | not re-run | not re-run |
| HSL qualifier, match color, auto color | Next | works (present) | Buttons on the Color page; not exercised. | fixed (honesty): + Auto Color and + Match Color added identity effects; now disabled until a measuring tool exists | not re-run |
| iPhone HDR tone mapping | Core | untested | No HDR clip made. | not re-run | not re-run |

## Audio

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Waveforms on clips | Core | works | Talk shows bursts and gaps, music shows the beat. | not re-run | not re-run |
| Clip volume with keyframes, pan, fades | Core | works (cloud/gap-misc) | Inspector on an audio clip: Fades (Fade In, Fade Out), Volume and Pan with stopwatches. Audio clips draw their volume as a line with keyframe dots (auto duck keys visible). xdotool drags on the top corner handles made a 2.07 s fade in and a 1.03 s fade out, one undo step each, without moving the clip. | not re-run | not re-run |
| Track mixer with meters, mute, solo, volume, pan, master | Core | works (cloud/gap-misc) | Mixer strips, pan knobs, M/S, faders, master and LUFS block render. With PulseAudio running the meters read -24 dBFS for a -24 dBFS tone during playback; with no output device at all they stayed empty, so razor-audio now free-runs on the wall clock when the device callback stalls: meters, LUFS and the playhead move with no device (screenshot mid-play). | not re-run | not re-run |
| Audio effects: EQ, compressor, limiter, gate | Core | works (present) | "+ Effect" on each strip; not applied. | not re-run | not re-run |
| Noise removal | Core | untested | | not re-run | not re-run |
| Loudness meter and normalize | Core | works (cloud/gap-misc) | LUFS panel with Target -14 and Reset; integrated -25.0, momentary -25.0, true peak -23.7 during playback of the test tone, with or without an output device. Normalize menu item still disabled (Ask AI has it). | not re-run | not re-run |
| Auto ducking | Core | works (cloud/gap-misc) | Audio > Auto Duck...: talk.wav on A1 (talking 1-4 s and 6-9 s), music on A2; Duck found 2 stretches and wrote keys on the music (down to -15 dB 1-4 s and 6-9 s, fades 250/600 ms) as one undo step "Auto Duck". | works: export measured 12 dB down under talk (-34.5 vs -22.8 dB below 100 Hz) | not re-run |
| Voiceover recording | Core | works (cloud/gap-misc) | Audio > Record Voiceover...: armed A2, system default input (PulseAudio null-sink monitor with a tone playing), playhead 4 s. Count-in 3, 2, 1 over playback, REC with a level meter, Stop: "Voiceover 1" (3.3 s, 48 kHz float WAV, peak -1.6 dB) landed on A2 at exactly 4.000 s as one undo step; Undo removed it. | not re-run | not re-run |
| Beat detection, speech generator, enhance, reverb | Next | untested | Need helper. | fixed: Cut to the Beat read the camera audio (102 BPM) instead of the song and snapped cuts between frames; now 120 BPM, 11 of 11 cuts on beats and frames. Enhance Speech menu entry wired | not re-run |

## Export

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Presets | Core | works | YouTube 1080p/4K, Instagram Reel, TikTok, Square, 4:5, ProRes, H.265, AV1, WAV/MP3/AAC, PNG still/sequence, GIF. | works: instagram_reel h264 1080x1920 30 fps AAC, 60.400 s | works: changed CRF to 21, Save Preset as "Mustangs Reel" under My Presets, saved over it with no duplicate (Settings/presets.json) |
| H.264 / HEVC / ProRes / AV1 in MP4, MOV, MKV | Core | works (H.264 MP4 checked) | instagram_reel export: h264 1080x1920 30 fps, AAC, 20.000 s; frames at 2 s and 9 s match the timeline (rotation kept, talk at its 1 s frame). | works (H.264 MP4) | works: H.264 1080x1920 30 fps AAC, 29.567 s, Verify after export said Done, checked |
| Export on the helper or here | Core | works (here) | "This PC (full power)" path ran; helper unreachable. | not re-run | This PC works; Render helper fails with a clear message ("10.0.0.9 isn't answering: start it, or pick This PC"). Fixed: the footer warns before queueing on a helper that's down. The Render on row sat below the fold (fixed: now beside the Queue button in the footer, screenshot checked) |
| Export queue | Core | works | Job queued and finished ("Done"); queue list on the Export page. | not re-run | works; the "Saved ... under My Presets" note never cleared (fixed: 6 s or the next change) |
| Export captions SRT, stills PNG, EDL, FCPXML, OTIO | Core | works (cloud/gap-captions) | File > Export > Timeline: EDL, FCPXML, Final Cut XML, OTIO; File > Import > Timeline reads them back as a new sequence. A cut, two-clip project came back with the same cuts and source ins from all four, and a second export of each import matched the first except for the sequence name. Result toast lists what a format couldn't carry (EDL: captions). | not re-run | not re-run |
| Every export checked against the preview | Core | untested | | works after the monitor fix: frames at 2, 5, 12, 22, 25 s match the timeline (same source frames, title, captions, flare spot, look) | not re-run |
| Render previews, smart rendering | Next | untested | | not re-run | not re-run |

## Ask AI

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Ask AI panel and tools | Core | works (self-test) | Panel shows "claude new session - ready". RAZOR_SHOT_AI: get_project, split at 3 s, look (54 KB JPEG) through the real tool server; one undo step "Ask AI: self-test". No claude CLI here, so no real chat. | not re-run | works with the real claude CLI: "make the slow mo longer" ran get_project, trim, rate stretch, speed, look, one undo step. Fixed: names Claude (capitalized), shows bold, code and bullets instead of raw markdown, long prompts wrap |

## Interface

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) | Round 3 (cloud/qa-3) |
|---|---|---|---|---|---|
| Pages: Media, Edit, Color, Audio, Export | Core | works | All five pages render with their layouts; Shift+1..5. | not re-run | not re-run |
| Cut page | (asked) | missing | No Cut page in this branch. | works: import to bin, mark and Append 12 shots; the script's source: step now puts the Cut viewer on the source like a strip pick | works: Smart Insert, Append, Ripple Overwrite, Close Up, Place on Top, Source Tape |
| Menus | (asked) | works (fixed) | File, Edit, Clip, Sequence, Marker, Window, Help open and run. Fixed: every checkmark (Snap, Linked, current page, canvas) showed as an empty box. | works: all 95 enabled items run on the reel with no panic; 3 dead entries wired (Templates, Enhance Speech, Apply LUT); 12 still disabled (see round 2 notes) | works: File > Import, New, Export submenus; highlight inset evenly |
| Help search | (asked) | missing | Help has only Keyboard Shortcuts and About. | not re-run | works: "export" lists every export item with its menu path and shortcut |
| Dockable, resizable panels and saved workspaces | Core | works (cloud/gap-misc) | Dragging the Markers tab out made a floating panel; Reset Page Layout exists. Window > Workspaces: Default plus saved ones with a check, Save As Workspace... (name prompt), Reset Workspace, Delete Workspace. Saved "Plain", added Jobs and Audio Mixer and saved "Mixing"; switching between them swapped the layouts; Settings.json kept them. | not re-run | works: Markers tab dragged over the program monitor shows the amber outline, zone guides, drop area and Add as Tab / Dock Right labels; dropped as a tab |
| Flat dark theme | Core | works | Matches Design.md tokens by eye. | not re-run | not re-run |
| Opens in under a second, 60 fps timeline | Core | untested | Software GPU here (UI 1 to 2 ms per frame reported). | not re-run | UI 1.0 to 1.3 ms a frame (p95 1.4) in the timeline bench on llvmpipe; playback 2 to 3 fps here (software decode and GPU), not judgeable |

## Other things found

- Timeline zoom changes when switching pages (Edit page showed 0 to 30 s after coming back from Color).
- The app reopens on the last page used (Export), which surprised me once; probably intended.
- Export output defaults to a relative "./Sequence 1.mp4".
- The source monitor clock isn't frame-snapped (stops at 2.416 s), so source marks can land between frames.

## Gap pass (cloud/gap-edit, 2026-12-09)

The Core editing rows marked missing or partial above, built and walked in the real app under Xvfb (CPU adapter) with `RAZOR_SHOT_DO` steps and xdotool, every screenshot read. Test clips were made with ffmpeg (testsrc2 and SMPTE bars with frame numbers burned in, sine tone), not real footage, so Features.md isn't ticked yet.

| Feature | Status | Evidence |
|---|---|---|
| Several sequences in tabs | works | File > New > Sequence (Ctrl+N) and the + on the tab strip open "Sequence N" in a tab after the current one, with the current settings. Clicking a tab switches; each sequence keeps its playhead and zoom (51.6 pps came back after visiting another). Double-click renamed a tab to "Interview" with typed keys, Ctrl+Z put "Sequence 2" back. Middle click and the X close a tab (the sequence stays in the bin); right-click has Rename, Duplicate, Close, Close Others, Delete Sequence. Undo of New Sequence while it's open falls back to the active sequence. Sequences and their tabs survive save and reopen. |
| Sequences in the bin | works | The All view lists sequences and adjustment layers above the media (the open one in the accent color). Double-click opens a sequence; dragging "Nested Sequence 1" onto V2 at 12 s with the mouse made a linked nested clip on V2/A2. |
| Nested sequences | works | Clip > Nest on a linked clip made "Nested Sequence 1" (V1/A1 nested); double-clicking the nested clip with the mouse at about 3 s opened it in a tab at 00:00:02:27. Clip > Open Nested Sequence and the clip menu do the same. Undo of Nest restores the clips. |
| Adjustment layers | works | File > New > Adjustment Layer puts one in the bin; a real mouse drag onto V2 at 2 s placed a 5 s adjustment layer; Invert on it turned the whole program picture negative, letterbox included. |
| Append, Replace | works | Clip > Append to End (F10) put the source's 1.000 to 2.533 range after the last clip. Clip > Replace With Clip > From Source Monitor swapped b for a under the selection (video and sound), keeping timing; undo puts b back. |
| Grouping | works | Ctrl+G grouped a and b; a real click on b then selected all four parts. Ctrl+Shift+G ungroups. |
| Freeze frame | works | Clip > Video Options > Add Frame Hold at 4 s: a plays 0 to 4, then holds frame 4.000 to 10 s, sound untouched. Insert Frame Hold Segment put a 2 s hold at 4 s and pushed the rest 2 s later. Both in the clip menu. |
| Source monitor marks on frames | works (fixed) | After playing the source and stopping, the clock read frame 117; srcseek 2.4167 lands on frame 73; Mark Out sets frame 74; Go to End lands on the last frame (299). |
| Timeline zoom across pages | works (fixed) | Cause: the first fit happened on whichever page drew the timeline first (the Color page's wide timeline gave the Edit page 90 pps, hiding half the sequence). A fitted timeline now fits each page's width (Color 90, Edit 51.6); a hand zoom (82.6) stays exactly across Color and Audio. |
| Export output folder | works (fixed) | Unsaved: /root/Videos (home/Videos when the system names no Videos folder). After saving to proj/Gap Test.razorproj the folder follows to that folder. Typed or picked folders stay. |

## Round 2 (cloud/qa-2, 2026-12-09): a 60 second vertical hockey reel on the merged app

Built `razor-app` from cloud/app-next (about 25 branches merged) on Linux with the llvmpipe Vulkan adapter (`RAZOR_GPU=llvmpipe`; `RAZOR_GPU=cpu` no longer finds it, since razor-gpu matches the adapter name). Cut a real 60 s 9:16 reel the way a team reel goes: five files into the bin (rotation-90 iPhone MOV, 4K HEVC, 25 fps talking clip, 120 bpm music, PNG still), twelve shots marked and appended on the Cut page, then on the Edit page a music bed on A2, a title, three SRT captions, a dissolve, a full-length adjustment layer with the Teal Orange look, Lens Flare on a landscape HEVC shot, Cut to the Beat, Auto Duck, then an Instagram Reel export. Driven with `RAZOR_SHOT_DO` (new steps: `RAZOR_SHOT_IMPORT_BIN=1`, `param:V1@secs:<effect>:<param>:<value>`) and xdotool on a held window (real mouse drags for every trim tool, real typing in the Inspector, real shortcut keys). Every screenshot was read; export frames were compared with program monitor frames by pixel value. xdotool needs `xdotool windowfocus` first (Xvfb has no window manager) or keys go nowhere.

### Fixed on cloud/qa-2 (one commit each)

1. Lens Flare drew in the black bars of a landscape clip on a vertical sequence (the known bug). Effects now get the picture rect (`PassCtx::frame` / `picture()`); the flare's light, streak and ghosts follow it. GPU test.
2. Same bug in every effect with a center: RGB Split, Zoom Punch, Speed Lines, Tilt Shift, Radial Blur, Mirror, Lens Distortion.
3. Program and source monitors showed every frame a gamma too dark and oversaturated (still 169,32,33 shown as 101,4,4). egui 0.38 samples native textures as Rgba8Unorm; the monitors registered an sRGB texture. Grading by eye matched nothing; now the screen equals the export.
4. Source edits into a sequence of another frame rate ended between frames (25 fps clip in a 30 fps reel: 15.107 s, and every later cut followed). Edits now snap to whole sequence frames. Test.
5. Cut to the Beat used the first audio clip with beats as the song: the iPhone's camera audio on A1 (102 BPM), not the music on A2. Now the Music-tagged, then longest, clip.
6. Cut to the Beat put cuts on beats between frames (4.938 s). The grid is rounded to frames.
7. Ripple trims on split edits (which Cut to the Beat makes) moved V1 but not the linked sound or anything after it on A1: a second out of sync. Captions and markers never rippled. New op `ripple_trim_linked`; the live preview restores captions and markers each frame. Test.
8. Slip and Slide had the same partner rule and slipped the sound out of sync by the drag amount.
9. Titles > Templates..., Audio > Enhance Speech and Color > Apply LUT... were dead entries although the features were merged.
10. Color panel + Auto Color and + Match Color added identity effects (looked like they worked, changed nothing); now disabled with a note.
11. Tests guarding merge clashes: every default key has exactly one action, no menu lists an item twice.

### Still broken or annoying for cutting a reel (ranked)

1. Auto Color and Match Color don't exist as tools: nothing measures a frame to fill `razor.color.auto` / `razor.color.match`. For a reel shot under arena lights this is the first color tool you reach for.
2. Cut to the Beat rolls only the picture: the sound edge stays, so every snapped cut becomes an L or J cut whether you wanted one or not. The tools respect them now, but it's surprising.
3. After a ripple trim, a caption that spans the edit keeps its old end, so it hangs one beat over the next shot.
4. The Color page timeline shows only the top two tracks at default size; V1 (where the footage is) needs a scroll.
5. The Source monitor shows a black frame for an audio-only clip (no waveform), so marking a song is blind.
6. Selecting a title draws the transform box around the whole canvas, not the text.
7. Inspector controls clip on the right at the default panel width (Save style button, italic and caps toggles), same as round 1.
8. Still dead menu entries (shown disabled, not faked): File > Export > Frame as Image, Edit > Preferences, Clip > Audio Channels / Scale to Frame Size / Rename, Sequence > Render Previews, Titles > Auto Captions (needs helper transcripts), Color > Auto Color / Match Color, Audio > Normalize, View > Show Waveforms / Show Thumbnails. Built on cloud/menu-items (2026-12-09) and checked in the app under Xvfb: Frame as Image (PNG and JPEG at full sequence size, Import into project), Preferences, Audio Channels (stereo, left, right, mono, swap, dual mono; Left measured on both channels of an export), Scale to Frame Size and Set to Frame Size, Rename (clips, bin items, sequences, tracks, markers), Render Previews and Delete Render Files with the red, yellow and green render bar (62 frames played from the preview file), Auto Captions (says plainly when the helper is unreachable; built a caption track from a finished transcript), Normalize (-1 dBFS peak measured -0.9, -16 LUFS measured -16.0), Show Waveforms and Show Thumbnails. Auto Color and Match Color stay disabled (another session).
9. Import of several files at once with placement puts audio-only files on A1 in sequence order, so a still after the song lands 70 s later on V1.
10. Audio tagging without the helper tags all three synthetic audio files as music (talk included), so Auto Duck and Smart Edits can't rely on roles here.
11. Project Manager and Revert To call the project "Untitled" (its internal name) while the title bar shows the file name.
12. The Auto Duck and Smart Edits panels stay open over the Source monitor after use.

Not tested here: proxies, transcripts, auto captions and anything else on the render helper (unreachable from the cloud), USB import, real camera footage, HDR. The razor-fx visual tests need PNG fixtures that aren't in the repo (failed before and after these changes).

## Round 3 (cloud/qa-3, 2026-12-09): Baron's feedback, first launch, a 30 second hockey highlight

Built `razor-app` from cloud/app-next (about 35 branches merged) on Linux, `RAZOR_GPU=llvmpipe`, Xvfb, PulseAudio. Footage made with ffmpeg: five iPhone-style portrait clips stored 1920x1080 with display rotation 90 (`ice1_hevc`, `bench_hevc` HEVC; `ice2_h264`, `goal_h264` H.264; `slomo_240` H.264 at 240 fps), each with pink-noise camera sound, plus `crowd.wav` (20 s brown noise swelling) and `track128.mp3` (40 s, kick every 60/128 s). Every screenshot was read; the walk ran on an empty `RAZOR_ROOT` with real xdotool keys and mouse on a held window, `RAZOR_SHOT_TRACE` logging every project change.

### Baron's feedback from last night

| Item | Round 3 | What was checked |
|---|---|---|
| Custom export settings | fixed | Export page: codec, size, rate, CRF, max rate, profile, level, color, data levels, audio codec, bitrate, loudness, captions, range, folder, name. CRF 21 saved as "Mustangs Reel" under My Presets; export matched it |
| Real drawn icons, no glyphs | fixed | Tool column, transport, track headers, bin, menus all draw from the icon atlas |
| Cursor/margin glitch beside the timeline | fixed as far as a screenshot shows | Ruler and navigator lines stop at the tool column; nothing cuts through the active tool box. The cursor shape itself doesn't show in Xvfb captures |
| Laggy middle-drag pan | fixed (bench) | Pan follows from the press with no threshold; timeline widget 0.17 ms, whole UI 1.04 ms a frame. Feel on the R7 not testable here |
| Stuttery zoom | fixed (bench) | Slider and `\` glide; 1.08 ms a frame during the zoom phase |
| Bigger playhead | fixed | 2 px line, 14x20 head with a dark rim |
| Laggy feel overall | can't judge here | UI p95 1.4 ms a frame; playback runs at 2 to 3 fps on software decode and llvmpipe, with 0 audio underruns |
| Resolve-style Cut page | fixed | Media strip, one viewer with Source / Source Tape / Timeline, Smart Insert, Append, Ripple Overwrite, Close Up, Place on Top, overview and detail timelines |
| Logo instead of the line by File | fixed | The split-edit mark sits left of File |
| Full menus, submenus, Help search | fixed | File > New / Import / Export / Project Settings submenus; Help search for "export" lists every export command with path and shortcut |
| Menu highlight margins | fixed | Highlight inset evenly on both sides; submenu lines up with its row |
| No live ms numbers in the status bar | fixed | Status bar shows messages and the save state only |
| Ask AI: Claude capitalized, built in | was not fixed, fixed here | On arrival the panel never named Claude ("Ready", "Can't reach the assistant") and showed raw markdown. Now "Claude is ready / Claude is thinking... / Can't reach Claude", bold, code and bullets render, long prompts wrap. A real claude run made "make the slow mo longer" as one undo step |
| Finished docking (yellow outline, replace hover) | fixed | Dragging the Markers tab: amber outline, zone guides, exact drop area, Add as Tab / Dock Right labels, tab slot marker; dropped as a tab |
| Source monitor sound | fixed | Source playback reports "audio on source" |
| Play at the end restarts | fixed | Program and Source both start over when Play is pressed at the end |
| No stutter | can't judge here | 0 audio underruns and skips; video frame rate is the container's software path |
| In/out marks undoable | fixed | Mark In, Mark Out, Undo, Undo, Redo, Redo, Clear In / Out / In and Out each undo |
| Drag clips from the bin to the timeline | fixed | Ghosts on V2 and A2 with a "3 clips" label; dropped linked clips at the ghost |

### First launch and the reel

- Empty root: the window opens on an Untitled project with hints in the bin ("No media yet"), Source ("No clip loaded, double-click media in the bin") and timeline ("Drop footage here, or Ctrl+I to import"). File > New > Project works.
- Import by drop: seven files through the real window-drop path land in the bin, the first opens in Source. File > Import > Media can't be tried here (no file dialog portal in Xvfb).
- Cut with real keys: L, K, I, L, K, O, period for seven shots; Home, I, End, O, period for the slow-mo; Up/Down to edit points, Left/Right frames, W and Q ripple trims; Ctrl+Shift+K and Delete to cut the song at the end. 29.567 s on V1, song on A2, crowd on A3 (tail snapped to the end).
- Speed ramp on the slow-mo, title typed in the Inspector, a caption typed in the Captions panel, Teal Orange on the Color page, export with the saved custom preset: 1080x1920 H.264, 29.567 s, SRT alongside, burned-in caption and title in the frames, ramp measured in the frames.

### Fixed on cloud/qa-3 (one commit each)

1. Ask AI names Claude, capitalized, in its status, hints and errors (the runner said "claude exited").
2. Ask AI renders **bold**, `code` and bullets instead of raw markdown. Test.
3. Ask AI: a long prompt pushed the whole transcript off the left of the panel (right-to-left labels don't wrap).
4. Exports of a never-saved project defaulted to the user's Videos folder (C: on Baron's PC, which is full); now `<root>\Exports` on F:. Test.
5. Open Project starts in Razor's Projects folder when nothing is recent.
6. The first Ctrl+Z after an import undid hidden audio tags instead of the import: tags are now analysis bookkeeping. Test.
7. The tagging message listed all four roles whatever it found; now "Tagged 6 audio clips: 5 Ambience, 1 Music". Test.
8. Speed ramps had no UI: Speed / Duration (Ctrl+R) has ramp presets, slow speed defaulting to every frame of 240 fps. Test.
9. Edit page insert and overwrite (`,` `.`) put a 240 fps shot half a frame off the 30 fps grid, and every later cut with it. Test.
10. Insert and overwrite now scroll the timeline to the playhead; after a few edits the cuts were off screen.
11. Color page: a look with many clips selected went on one clip only; now all of them, one undo step. Test.
12. Export: "Saved ... under My Presets" never cleared, even next to the CUSTOM badge it contradicted. Test.
13. "1 cues", "1 markers", "A1 (1 clips)" in Captions, Markers, Auto Duck and Delete Track.
14. Media bin search hint cut to "Search na..." at the default width.
15. Shot script `drop:<files>` step (a window drop through the real path).
16. Export: "Ready" and Queue on Helper showed with the helper down and the job failed in the queue; the footer now warns "Helper 10.0.0.9 isn't answering: start it or pick This PC" (nothing switches to this PC on its own). Test.
17. After an overwrite at the end the program monitor showed the new clip's first frame: the seek reached the engine before the edited project and was clamped to the old end. Insert, overwrite and Cut page edits now seek after the engine has the edit.

### Fixed after round 3 (cloud/qa-3-fixes)

18. Lengthening a ramped clip froze its last frame. Past the last remap key the clip now plays on at the speed the ramp ended on (a hold stays held), the source-to-timeline mapping follows, and the tail can extend until the media runs out. razor-core test.
19. Export: Render on (helper or this PC) moved from below the fold to the footer, beside the Queue button. Screenshot checked.
20. Preferences shows the cache folder Razor really uses and Razor's root (settings, projects, autosave, versions on hover); closing without editing the field leaves the project setting alone. Screenshot checked (a shot run's /tmp root). Test.
21. After an import only the last item is selected in the bin, like Premiere. Screenshot checked. Test.
22. Ask AI tool lines name clips ("trim ice1.mov (V1 at 4.00s) tail"), media and tracks instead of ids. Test (no claude CLI run here).

### Still rough (ranked)

1. Caption text here rendered in a fallback font with wide gaps and dark digits; this container has none of SF Pro, Segoe UI or Arial, so likely not on Baron's PC, but not proven.
2. File > Import and Save As dialogs can't be tried in this container.

## Round 4 (Baron's PC, 2026-12-10): sequence shape, caption fonts, Ask AI as a creative editor

Release build on the R7, real files: a 1920x1200 game capture, Warm Up Nov 6 (iPhone, rotated, 59.94), and four Mustangs clips (Baron Goal Nov 6, Walkout Nov 14, Nov 22 Final Buzzer, Warm Up) with a 128 BPM track.

### Checked

- New project, game capture dropped in: Sequence 1 became 1920x1200 at 29.97 (its probe says 359/12). The frame fills the program monitor; before, it sat letterboxed in 1080x1920.
- Warm Up appended from the bin: the sequence stays 1080x1920 and takes 59.94. Undo empties the timeline and puts back 30 fps.
- Caption fonts on Baron's PC: an SRT cue renders in SF Pro Display, clean spacing, no fallback. Round 3's rough spot 1 is closed.
- Ask AI, three real Claude runs on "make this a hype reel for our insta, it's flat":
  - Run 1 rebuilt 61 s into 20.4 s on the downbeats, opened on the dogpile, slipped the goal onto a downbeat, punched in, hard music stop. Asked for notes only, it gave five timecoded notes and edited nothing.
  - Run 3 set the canvas to 9:16 first, used review_cut before and after (7 of 7 cuts on the beat, 2.5 s average shot), keyframed a push-in on the goal, teal and orange at 45% on an adjustment layer, -14 LUFS.

### Fixed (one commit each)

1. New sequences take their frame size and rate from the first video clip (Final Cut's rule). Import and Place shapes first and cuts on the new rate.
2. "1 captions" in the caption import and export toasts.
3. Screenshot walks stalled on `RAZOR_SHOT_SETTLE` and `sleep:` when the window was idle: holds now wake the window.
4. `ask:<message>` script step: a real Claude turn through the Ask AI panel, logged to stderr.
5. A transcript with no speech (`"segments": []`, most rink and crowd clips) was "unreadable" and broke every speech tool for the whole sequence. Whisper's crowd-noise inventions ("Thank you very much.", no_speech_prob 0.71) are dropped.
6. Ask AI: review_cut (shot list, pacing, beats, speech, contact sheet), speed_ramp (hit, punch, slow_out, speed_up or points), normalize_loudness puts a master limiter in when peaks hold it back, and a creative direction section in the prompt.
7. When Claude makes or switches to another sequence, the timeline opens it (it looked like nothing happened).

### Still rough (ranked)

1. Claude sometimes opens and closes a reel on the same clip, even with the prompt against it. It says so and offers the swap.
2. Replies to big creative requests run about eight lines; the prompt asks for fewer.
3. Fixed after the round: `real_project_imports_and_finds_its_media` expected the app's nearby search to find the media, but razor-prproj already relinks them through the project's RelativePath while reading it.
