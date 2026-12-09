# Razor - QA pass (cloud/qa, 2026-12-09)

Built `razor-app` on Linux (FFmpeg 6.1 system libs, llvmpipe Vulkan, Xvfb, PulseAudio null sink) and drove the real `Razor` binary two ways: the scripted shot mode (`RAZOR_SHOT_DO` steps added in `wire/script.rs`, with `state:` dumps and mid-run `snap:` screenshots) and xdotool mouse and keyboard on a held window (`RAZOR_SHOT_HOLD` plus `RAZOR_SHOT_TRACE`, which prints the timeline on every project change). Every screenshot was read.

Test footage, made with ffmpeg: `iphone.mov` (1920x1080 H.264 stored, display rotation 90, so 1080x1920 portrait, 30 fps, AAC), `hevc4k.mp4` (3840x2160 HEVC hvc1, 6 s), `talk.mp4` (1920x1080 25 fps, speech-like gated pink noise with pauses), `music.mp3` (120 bpm kick plus tone, 20.04 s), `still.png` (1920x1080).

Status: **works**, **broken**, **missing** (no UI to reach it), **untested** (this container can't exercise it; reason given). "Fixed" means it was broken at the start of the pass and works after a commit on this branch.

## Project and media

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Projects: new, open, save, autosave, version history | Core | works (cloud/gap-misc) | `save:` wrote proj1.razorproj; reopening it with RAZOR_SHOT_PROJECT restored cuts, marker and frame-exact times. File > Revert To... lists autosaves and saved versions (every Save now also keeps a copy in Versions/) with time and a change summary ("1 clip changed", "First version"). Open Read-Only showed the ungraded first version with a Restore/Back banner and refused an edit; Back returned the project with its undo history; Restore was one undo step ("Restore Saved Version") and Undo took it back. Save As / Open dialogs (rfd) can't open in this container. | works: reel saved and reopened between five scripted phases; File > Revert To opens. Names the versions after the project's internal name ("Untitled") while the title bar shows the file name cloud/reel-fixes: Revert To now says Versions of "Hockey Reel" for a project saved as Hockey Reel.razorproj (the title bar name). |
| Media bin: import by drag and drop, bins, list and thumbnail views, search | Core | works (fixed) | 5 files imported and placed; "ip" filters to 1 of 5; grid view shows thumbnails and durations; bin item dragged to V2 at 30 s made a linked V2/A2 clip. Fixed: grid view's size slider drew over the search box. Window drop not tested (no file manager in Xvfb). | works: 5 files into the bin with RAZOR_SHOT_IMPORT_BIN cloud/reel-fixes: dropping several files places clips and stills in order on V1 from the drop point and a song on its own audio track at the drop point (five-file drop: V1 at 0, 7.9, 15.9, 23.9; song at 0 on A2). |
| Labels, colors, ratings (favorite / reject), notes on clips | Core | works | Star in the bin footer made a "Rating" undo step; clip right-click has Label submenu; Notes field present. | not re-run |
| Formats through FFmpeg (H.264, HEVC, ProRes, ...) | Core | works for what was tried | H.264 MOV and MP4, HEVC 4K, MP3, PNG all probe, decode and draw on the program monitor. ProRes, DNxHR, AV1, VP9, MKV, WAV, FLAC not tried. | works: H.264 MOV 30 fps, HEVC 4K, 25 fps H.264, MP3, PNG in one 30 fps reel |
| iPhone rotation read from metadata on import | Core | works | Bin shows "1080x1920 rotated 270" for the rotation-90 file; source and program frames match ffmpeg's own autorotate frame pixel for pixel in orientation; export keeps it. | works: rotation-90 MOV set the first sequence to 1080x1920 and plays upright |
| Proxies made on the helper for HEVC and 4K, with toggle | Core | untested | Helper 10.0.0.9 unreachable from the cloud box ("helper jobs are skipped"). | not re-run |
| Relink missing media | Core | untested | Code path exists in the bin; no offline media made in this pass. | not re-run |
| iPhone and camera import over USB | Core | untested | No device. | not re-run |
| Card offload | Next | untested | No card. | not re-run |
| Project manager | Next | untested | Not reachable from the app UI in this branch (razor-manage crate). | not re-run cloud/reel-fixes: File > Project Manager opens; collect folder and project name follow the file name (Collected/Hockey Reel), not "Untitled". |
| Background analysis on the helper | Core | untested | 16 analysis jobs queued on import; helper unreachable. | local passes work: silences, beats (120 BPM on the music), loudness, color stats |
| Smart bins | Next | works | Video, Audio, Stills, Favorites, Rejects, Offline listed; search offers "Save search as smart bin". | not re-run |
| Search footage by what's said (transcript search) | Next | untested | Needs helper transcripts. | not re-run |

## Editing

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Source and program monitor, mark in and out | Core | works (fixed) | Double-click opens a clip in Source; I/O on both monitors set marks; GoToIn/Out move. Fixed: source marks weren't undoable (Undo in Source undid a timeline edit) and were lost on reopening the clip. | fixed: both monitors drew a gamma too dark (egui 0.38 wants Rgba8Unorm native textures); now equal to the export pixel for pixel |
| Undo/redo of in and out marks | Core | works (fixed) | Sequence marks: Undo, Undo, Redo, Redo restored 2.000/4.033 exactly. Source marks now undo, redo and persist in the project. | not re-run |
| Timeline with any number of video and audio tracks | Core | works | Sequence menu Add Video/Audio Track; Type tool put a title on V2. | not re-run |
| Track targeting, lock, mute, solo, hide | Core | works (fixed) | Fixed: the track name area sat over the header buttons and ate every click. Now lock (drag on locked V1 changes nothing), eye, M and S toggle and undo. | not re-run |
| Insert, overwrite, append, replace, three-point editing | Core | partial (fixed) | `,` and `.` insert/overwrite at the sequence in or playhead. Fixed: three-point edits ignored the sequence out (clip ran past it); now the marked range sets the length, out-only backtimes. Append and Replace have no UI. | fixed: a 25 fps clip cut into a 30 fps sequence ended between frames and pushed every later cut off the grid; edits now land on whole frames |
| Tools: Selection, Track Select, Razor, Ripple, Roll, Slip, Slide, Rate Stretch, Hand, Zoom, Text | Core | works (fixed) | All driven with real mouse drags: ripple head +1 s shifted later clips; roll moved a cut 15.1 to 16.1; slip moved src in 1.0 to 1.5; slide +1 s; razor cut; track select took everything after 20 s; hand scrolled; zoom zoomed; T made a title. Fixed: Rate Stretch on a linked clip stretched only the video (audio stayed 6 s, video went to 9 s). | fixed: Ripple, Slip and Slide left the linked sound behind on split edits (sync slipped 0.5 to 1 s); real mouse drags now keep picture and sound together. Roll, Razor, Rate Stretch work cloud/reel-fixes: a ripple trim now trims captions across the edit like the clip (a cue that ended with the shot ends with it). |
| Ripple delete, lift, extract, close gaps | Core | works | State dumps after each show the expected positions and source ins; each undoes. | not re-run |
| Snapping, linked audio and video, grouping | Core | partial | Snapping (cut landed on 15.1, slide on 1.033) and linked moves work; Link/Unlink in the clip menu. Grouping has no UI. | partial: Cut to the Beat leaves split edits where only the picture moved (sound edges stay), which the tools now respect |
| Markers with colors, notes, chapter markers | Core | works | Add Marker at 10 s and 20 s, Next Marker from 0 lands on 10 s, Clear Marker removes it and Undo brings it back; ruler context menu has Edit Marker and Marker Color. | fixed: markers and captions after a ripple trim now move with the picture |
| Undo and redo, copy and paste, paste attributes | Core | works | Copy then Paste at 26 s overwrote correctly; Paste Attributes in Edit menu and clip menu. | not re-run |
| J/K/L shuttle, frame step, Premiere shortcuts, custom shortcuts | Core | works (fixed) | Program: L to 1x, L again 2x, K stops, J reverses. Fixed: in Source, J rewound the program instead of the source, and L only played 1x. Shortcut editor in Edit and Help menus. | works: test proves every default key has exactly one action and none collides with F1, Esc or the multicam 1 to 9; real keys Shift+2/3/4, M, Ctrl+Z, Ctrl+W, backtick |
| Playback start, stop, loop, replay at the end | Core | works (fixed) | Space at the sequence end restarts from 0; loop with in/out cycled 2.0 to 3.0 for 2.5 s. Fixed: Space at the end of a source clip did nothing. | not re-run |
| Several sequences open in tabs | Core | missing | One "Sequence 1" tab; no New Sequence command. | works (menu sweep made two more) |
| Nested sequences | Core | missing | No Nest command in menus or clip menu (ops exist in razor-core). | not re-run |
| Adjustment layers | Core | missing | Not in the effects browser (search "adj" finds only Transform). | works: teal and orange look over the whole reel, same in preview and export |
| Speed and duration, reverse, freeze frame | Core | partial | Speed / Duration dialog with Reverse and Ripple opens; inspector has Speed and Reverse. Freeze frame has no UI. | not re-run |
| Speed ramps | Next | untested | Not looked at. | not re-run |
| Text-based editing, scene edit detection, sync by waveform | Next | untested | Need helper analysis. | not re-run |
| Multicam editing | Next | untested | Multicam panel exists in Window > Panels; no multicam clip made. | not re-run |

## Effects, graphics and titles

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Inspector: position, scale, rotation, anchor, crop, opacity, blend modes | Core | works | All rows present for a video clip; dragging a value is one undo step ("Change Blurriness"). | not re-run |
| Keyframes on every parameter, with ease and Bezier | Core | works (basic) | Stopwatch on, move 1 s, change value: keyframe diamond set, prev arrow lit. Ease/Bezier curves not tried. cloud/gap-captions: clips now draw the keys of one parameter (clip menu Show Keyframes picks it); a real mouse drag moved a Scale key 8 s to 7 s as one "Move Keyframe" step. | not re-run |
| Transitions | Core | works | Ctrl+D at a cut adds a centered dissolve; frame at the cut is a 50/50 blend. Without a tail handle the last frame repeats. | works: dissolve at 5 s is a 50/50 blend in the export |
| Effects: blurs, sharpen, vignette, glow, noise, mosaic, mirror, lens distortion | Core | works (fixed) | 18 video effects listed. Gaussian Blur at 55 px visibly blurs the preview. Fixed: effect rows ignored clicks and double-clicks (only drag worked). | fixed: Lens Flare and every effect with a center (RGB Split, Zoom Punch, Speed Lines, Tilt Shift, Radial Blur, Mirror, Lens Distortion) used the canvas, not the picture, on letterboxed clips |
| Generators: solid, gradient, bars, noise | Core | works | Generators section in the browser (Color Matte found by "solid"). | not re-run |
| Titles: font, size, color, stroke, shadow, background box, alignment | Core | works | New Title at playhead renders "Title" on the program monitor; inspector has every listed control. Right edge of the title inspector clips at a 760 px panel. | works: typed MUSTANGS HOCKEY in the Inspector with real keys, one undo step. The program monitor's box marks the whole canvas, not the text; Inspector still clips on the right cloud/reel-fixes: the selection box hugs the title text; real mouse drags moved it and scaled it about its own center. Inspector Font, Weight (I, AA), Saved Styles and Enabled fit at the Edit, Color and Media page widths. |
| Title animations and saved title styles | Core | works (present) | Animate In dropdown and Saved Styles row present; animations not played back. | not re-run |
| Shapes: rectangle, ellipse, line | Core | works (cloud/gap-captions) | Effects browser > Generators lists Rectangle, Ellipse, Line; each drops as a shape item with fill, stroke, corner radius and Transform in the Inspector. A rounded red rectangle with white stroke, a blue ellipse with yellow stroke and a green line showed on the program monitor and in an exported MP4 frame. | not re-run |
| Captions: auto from transcript, styling, SRT import/export, burned in | Core | works except auto (cloud/gap-captions) | File > Import > Captions read a 3-cue SRT into a new track; File > Export > Captions wrote SRT (same as the source but for a trailing blank line) and VTT. Caption tracks now have timeline lanes: with xdotool, click, body drag (+2 s), edge trim (snapped to the next cue), double-click edit, double-click add, Delete and Ctrl+Z all worked, each one undo step. Auto still needs a transcript (helper). | works: SRT import, burned into the Instagram export at the right times cloud/reel-fixes: ripple trims cut a caption across the edit (5.0-7.9 became 5.0-7.233 after a 20 frame ripple); Cut to the Beat moves a caption edge that sat on the cut. |
| Shape masks, chroma key, stabilization | Next | untested | Keying category exists in the browser; not applied. | not re-run |

## Color

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Basic correction | Core | works | "+ Basic Correction" adds it; Exposure +2 visibly brightens the program monitor. | works |
| Color wheels | Core | works (present) | Window > Panels > Wheels; not exercised beyond opening. | not re-run |
| Curves | Core | works (present) | Window > Panels > Curves; not exercised. | not re-run |
| LUTs (.cube), creative looks | Core | works (fixed) | Looks row on the Color page. Fixed: the first click on a look added the looks effect set to None. LUT folder defaults to F:\Space\Razor\LUTs; not tried. | works: Color > Apply LUT... now adds the LUT effect (was a dead entry) |
| Scopes: waveform, vectorscope, RGB parade, histogram | Core | works | Live waveform of the program frame on the Color page; all four tabs present. | not re-run |
| Before and after split view | Core | works (cloud/gap-misc) | Color page program monitor: Compare menu (Wipe, Side by Side) and Ctrl+W. With Black & White on the clip, the wipe showed color left of the divider and gray right; side by side showed both halves labelled Before and After. The before frame is rendered with every razor.color effect off and holds while playing. | works: Ctrl+W wipe on the Color page |
| Vignette | Core | works (present) | "+ Vignette" on the Color page. | not re-run |
| HSL qualifier, match color, auto color | Next | works (present) | Buttons on the Color page; not exercised. | fixed (honesty): + Auto Color and + Match Color added identity effects; now disabled until a measuring tool exists |
| iPhone HDR tone mapping | Core | untested | No HDR clip made. | not re-run |

## Audio

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Waveforms on clips | Core | works | Talk shows bursts and gaps, music shows the beat. | not re-run cloud/reel-fixes: the Source monitor draws an audio-only clip's waveform with in, out and playhead (song marked 5 to 15 s). |
| Clip volume with keyframes, pan, fades | Core | works (cloud/gap-misc) | Inspector on an audio clip: Fades (Fade In, Fade Out), Volume and Pan with stopwatches. Audio clips draw their volume as a line with keyframe dots (auto duck keys visible). xdotool drags on the top corner handles made a 2.07 s fade in and a 1.03 s fade out, one undo step each, without moving the clip. | not re-run |
| Track mixer with meters, mute, solo, volume, pan, master | Core | works (cloud/gap-misc) | Mixer strips, pan knobs, M/S, faders, master and LUFS block render. With PulseAudio running the meters read -24 dBFS for a -24 dBFS tone during playback; with no output device at all they stayed empty, so razor-audio now free-runs on the wall clock when the device callback stalls: meters, LUFS and the playhead move with no device (screenshot mid-play). | not re-run |
| Audio effects: EQ, compressor, limiter, gate | Core | works (present) | "+ Effect" on each strip; not applied. | not re-run |
| Noise removal | Core | untested | | not re-run |
| Loudness meter and normalize | Core | works (cloud/gap-misc) | LUFS panel with Target -14 and Reset; integrated -25.0, momentary -25.0, true peak -23.7 during playback of the test tone, with or without an output device. Normalize menu item still disabled (Ask AI has it). | not re-run |
| Auto ducking | Core | works (cloud/gap-misc) | Audio > Auto Duck...: talk.wav on A1 (talking 1-4 s and 6-9 s), music on A2; Duck found 2 stretches and wrote keys on the music (down to -15 dB 1-4 s and 6-9 s, fades 250/600 ms) as one undo step "Auto Duck". | works: export measured 12 dB down under talk (-34.5 vs -22.8 dB below 100 Hz) |
| Voiceover recording | Core | works (cloud/gap-misc) | Audio > Record Voiceover...: armed A2, system default input (PulseAudio null-sink monitor with a tone playing), playhead 4 s. Count-in 3, 2, 1 over playback, REC with a level meter, Stop: "Voiceover 1" (3.3 s, 48 kHz float WAV, peak -1.6 dB) landed on A2 at exactly 4.000 s as one undo step; Undo removed it. | not re-run |
| Beat detection, speech generator, enhance, reverb | Next | untested | Need helper. | fixed: Cut to the Beat read the camera audio (102 BPM) instead of the song and snapped cuts between frames; now 120 BPM, 11 of 11 cuts on beats and frames. Enhance Speech menu entry wired cloud/reel-fixes: Cut to the Beat moves each shot's sound with its picture (A1 cuts landed on 7.0, 14.5, 22.0 with V1); "Picture only (L and J cuts)" in Smart Edits keeps the old behaviour. |

## Export

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Presets | Core | works | YouTube 1080p/4K, Instagram Reel, TikTok, Square, 4:5, ProRes, H.265, AV1, WAV/MP3/AAC, PNG still/sequence, GIF. | works: instagram_reel h264 1080x1920 30 fps AAC, 60.400 s |
| H.264 / HEVC / ProRes / AV1 in MP4, MOV, MKV | Core | works (H.264 MP4 checked) | instagram_reel export: h264 1080x1920 30 fps, AAC, 20.000 s; frames at 2 s and 9 s match the timeline (rotation kept, talk at its 1 s frame). | works (H.264 MP4) |
| Export on the helper or here | Core | works (here) | "This PC (full power)" path ran; helper unreachable. | not re-run |
| Export queue | Core | works | Job queued and finished ("Done"); queue list on the Export page. | not re-run |
| Export captions SRT, stills PNG, EDL, FCPXML, OTIO | Core | works (cloud/gap-captions) | File > Export > Timeline: EDL, FCPXML, Final Cut XML, OTIO; File > Import > Timeline reads them back as a new sequence. A cut, two-clip project came back with the same cuts and source ins from all four, and a second export of each import matched the first except for the sequence name. Result toast lists what a format couldn't carry (EDL: captions). | not re-run |
| Every export checked against the preview | Core | untested | | works after the monitor fix: frames at 2, 5, 12, 22, 25 s match the timeline (same source frames, title, captions, flare spot, look) |
| Render previews, smart rendering | Next | untested | | not re-run |

## Ask AI

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Ask AI panel and tools | Core | works (self-test) | Panel shows "claude new session - ready". RAZOR_SHOT_AI: get_project, split at 3 s, look (54 KB JPEG) through the real tool server; one undo step "Ask AI: self-test". No claude CLI here, so no real chat. | not re-run |

## Interface

| Feature | Tier | Status | Evidence | Round 2 (cloud/qa-2) |
|---|---|---|---|---|
| Pages: Media, Edit, Color, Audio, Export | Core | works | All five pages render with their layouts; Shift+1..5. | not re-run |
| Cut page | (asked) | missing | No Cut page in this branch. | works: import to bin, mark and Append 12 shots; the script's source: step now puts the Cut viewer on the source like a strip pick |
| Menus | (asked) | works (fixed) | File, Edit, Clip, Sequence, Marker, Window, Help open and run. Fixed: every checkmark (Snap, Linked, current page, canvas) showed as an empty box. | works: all 95 enabled items run on the reel with no panic; 3 dead entries wired (Templates, Enhance Speech, Apply LUT); 12 still disabled (see round 2 notes) |
| Help search | (asked) | missing | Help has only Keyboard Shortcuts and About. | not re-run |
| Dockable, resizable panels and saved workspaces | Core | works (cloud/gap-misc) | Dragging the Markers tab out made a floating panel; Reset Page Layout exists. Window > Workspaces: Default plus saved ones with a check, Save As Workspace... (name prompt), Reset Workspace, Delete Workspace. Saved "Plain", added Jobs and Audio Mixer and saved "Mixing"; switching between them swapped the layouts; Settings.json kept them. | not re-run |
| Flat dark theme | Core | works | Matches Design.md tokens by eye. | not re-run |
| Opens in under a second, 60 fps timeline | Core | untested | Software GPU here (UI 1 to 2 ms per frame reported). | not re-run |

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
2. (Fixed on cloud/reel-fixes.) Cut to the Beat rolls only the picture: the sound edge stays, so every snapped cut becomes an L or J cut whether you wanted one or not. The tools respect them now, but it's surprising.
3. (Fixed on cloud/reel-fixes.) After a ripple trim, a caption that spans the edit keeps its old end, so it hangs one beat over the next shot.
4. (Fixed on cloud/reel-fixes.) The Color page timeline shows only the top two tracks at default size; V1 (where the footage is) needs a scroll.
5. (Fixed on cloud/reel-fixes.) The Source monitor shows a black frame for an audio-only clip (no waveform), so marking a song is blind.
6. (Fixed on cloud/reel-fixes.) Selecting a title draws the transform box around the whole canvas, not the text.
7. (Fixed on cloud/reel-fixes.) Inspector controls clip on the right at the default panel width (Save style button, italic and caps toggles), same as round 1.
8. Still dead menu entries (shown disabled, not faked): File > Export > Frame as Image, Edit > Preferences, Clip > Audio Channels / Scale to Frame Size / Rename, Sequence > Render Previews, Titles > Auto Captions (needs helper transcripts), Color > Auto Color / Match Color, Audio > Normalize, View > Show Waveforms / Show Thumbnails.
9. (Fixed on cloud/reel-fixes.) Import of several files at once with placement puts audio-only files on A1 in sequence order, so a still after the song lands 70 s later on V1.
10. (Fixed on cloud/reel-fixes.) Audio tagging without the helper tags all three synthetic audio files as music (talk included), so Auto Duck and Smart Edits can't rely on roles here.
11. (Fixed on cloud/reel-fixes.) Project Manager and Revert To call the project "Untitled" (its internal name) while the title bar shows the file name.
12. The Auto Duck and Smart Edits panels stay open over the Source monitor after use.

Not tested here: proxies, transcripts, auto captions and anything else on the render helper (unreachable from the cloud), USB import, real camera footage, HDR. The razor-fx visual tests need PNG fixtures that aren't in the repo (failed before and after these changes).

## cloud/reel-fixes (2026-12-09): round 2's reel list

Built on cloud/qa-2 and checked the same way: `razor-app` under Xvfb with `RAZOR_GPU=llvmpipe`, `RAZOR_SHOT_DO` walks (new: `smart:<op>[:picture]`, linked `trim:...:ripple`, roles in `state:` dumps), xdotool drags on a held window (the window sits at 8,8 on a bare Xvfb, so use `xdotool mousemove --window`), every screenshot read. Footage: three 8 s 1080x1920 clips with a sine each (one 25 fps), a 120 bpm kick-and-tone song, a PNG still, a two-cue SRT; for tagging an espeak-ng voice, speech over a song, a melodic song, QA-style gated pink noise and plain tones. One commit each:

1. Cut to the Beat moves each shot's sound with its picture. The linked roll only took sound cuts sitting exactly on the picture cut with sound on both sides; now every sound edge linked to either side goes to the new cut (a roll where they meet, a trim next to a still or a gap) and a caption edge on the cut follows. Smart Edits has "Picture only (L and J cuts)" for the old way (also `picture_only` on the AI tool). Test moved_cuts_take_the_sound_whatever_its_edge. In the app: cuts at 7.233, 14.567, 22.233 went to 7.0, 14.5, 22.0 on V1 and A1 together; with Picture only A1 stayed.
2. Ripple trims cut captions across the edit like the clip, and a head trim moves the captions inside the clip. Test ripple_trims_captions_across_the_edit_like_the_clip. In the app: "end of A" 5.0-7.9 became 5.0-7.233 with clip A.
3. The Color page timeline lays out only tracks with something on them, all the same height to fit, V1 in view if they can't all fit (`Chrome::fit_tracks`). Test fit_rows_show_tracks_with_content_and_fit. In the app: V2 title, V1, A1, A2 all in the strip.
4. The Source monitor draws a sound-only file's waveform with the in to out range, brackets, dimmed outside and the playhead; click or drag seeks.
5. Title handles go around the text block (measured with the renderer's fonts and units) or a shape's rect; scale and rotate turn about its middle. Test a_part_scales_and_turns_about_its_own_center. Inspector rows with fixed controls at the end lay out from the right, so nothing runs past the edge (combo box widths are only minimums).
6. Import and Place (files dropped on the timeline) puts clips and stills in order on the video track and songs on their own audio track from the drop point. Test several_files_place_shots_in_order_and_the_song_under_them.
7. Local audio tagging: a held tone's rhythm was rounding noise, a beat made music of noise and of syllables, and one held peak counted as harmony; fixed, and the heuristic leaves a clip untagged unless sure windows of one role cover 40% of its sound (dialogue 30%). Synthetic suite 14/14; test heuristic_keeps_talk_and_tones_out_of_music. In the app with no helper: espeak speech and speech over a song are Dialogue, the songs Music, gated-noise talk and tones untagged.
8. Revert To, the Project Manager, the save prompt, the Premiere warning and the bin root use the title bar's name (`AppCtx::display_name`). Test manager_names_the_project_as_the_title_bar_does.

Not done here: Auto Color and Match Color (still the top item above), the dead menu entries, the Auto Duck and Smart Edits panels staying open. A real voice recorded on a phone wasn't available: the speech check is espeak-ng, so the heuristic's dialogue call on real talk with crowd noise is untested.
