# Editing

Every tool and every kind of edit in Razor, and what each one does to the clips around it.

## The timeline in one paragraph

A sequence has video tracks (V1 at the bottom, stacking up) and audio tracks (A1 at the top, stacking down). A new sequence starts with V1, V2, A1 and A2, at 1080x1920 (vertical), 30 fps, 48 kHz stereo, on black. Clips never overlap on a track. Time is stored in flicks (705,600,000 per second), so every frame rate lands on an exact tick and nothing drifts.

What goes where:

- Video from a file, titles, shapes, generators and adjustment layers go on video tracks.
- Audio from a file goes on audio tracks. A file with several audio streams gets one linked audio clip per stream, on the target track and the ones below it.
- Nested sequences and multicam clips go on either kind.
- Captions aren't clips. They live on caption tracks of their own (see Captions below).

Stills come in 5 seconds long.

## Track controls

Each track has:

- **Target:** where source edits land. See Three-point editing.
- **Lock:** a locked track can't be edited. Edits that name it fail with "track is locked". Edits across all tracks skip it.
- **Sync lock:** on by default. When an insert or extract pushes time around, sync-locked tracks move too, so your music and B-roll stay lined up with the cut.
- **Hide** (video) and **Mute** and **Solo** (audio).
- **Volume and pan** for the whole track, plus its own audio effects.

## Tools

| Key | Tool | What it does |
|---|---|---|
| V | Selection | Click to select, drag to move, drag an edge to trim. |
| A | Track Select Forward | Selects every clip from where you click to the end of the track. Good for making room. |
| B | Ripple Edit | Trims an edge and shifts everything after it on that track. |
| N | Rolling Edit | Moves a cut point between two clips. Total length stays the same. |
| R | Rate Stretch | Drag an edge to change the clip's speed instead of its content. |
| C | Razor | Click to cut a clip in two. |
| Y | Slip | Changes which part of the source plays, without moving the clip. |
| U | Slide | Moves a clip between its neighbours, trimming them to make room. |
| H | Hand | Drags the timeline view around. |
| Z | Zoom | Click to zoom in, Alt+click to zoom out. |
| T | Text | Click the viewer to add a title. |

## Trims, explained

In the diagrams, each letter is a frame. `|` is a cut. Lowercase letters are handles: source frames that exist in the file but aren't on the timeline.

Start with three clips:

```
before:  |AAAA|BBBB|CCCC|
```

### Normal trim (Selection tool)

Drag B's tail left two frames. B gets shorter and a gap opens. Nothing else moves.

```
after:   |AAAA|BB..|CCCC|
```

A normal trim stops at the neighbour (or the edge of a gap) and at the end of the media.

### Ripple trim (B, or Q and W)

Drag B's tail left two frames. B gets shorter and everything after it on that track pulls left. No gap.

```
after:   |AAAA|BB|CCCC|
```

Ripple trim only shifts the track you're trimming. It's limited by B's handles, not by its neighbours. Q ripple trims the clip's head to the playhead. W ripple trims its tail to the playhead.

### Roll (N)

Drag the cut between B and C right two frames. B gets longer, C gets shorter by the same amount. Nothing else moves.

```
before:  |AAAA|BBBB|CCCC|
after:   |AAAA|BBBBbb|CC|
```

A roll needs a clip on both sides of the cut. If one side is a gap you get "no adjacent item to roll with". B needs two frames of handle after its out point for this to work. If a transition sits on the cut, it moves with it.

### Slip (Y)

Drag B. The clip stays where it is and the same length, but a different part of its source plays.

```
source of B:   b b B B B B b b
before:            [B B B B]
after slip:    [b b B B]
timeline:      |AAAA|BBBB|CCCC|   (unchanged)
```

Slip is clamped to the media: you can't slip past the first or last frame of the file.

### Slide (U)

Drag B right two frames. B keeps its content and length but moves. A gets longer and C gets shorter to fill in around it.

```
before:  |AAAA|BBBB|CCCC|
after:   |AAAAaa|BBBB|CC|
```

The total length stays the same. If there's a gap on one side instead of a clip, the slide is limited by the gap.

### Rate stretch (R)

Drag B's tail. B plays the same source frames, faster or slower, to fill the new length. It stops at the next clip. Keyframes and speed ramps stretch with it. Multicam clips can't be rate stretched: flatten them first.

## Cutting and deleting

- **Split (Ctrl+K):** cuts every clip under the playhead on the targeted tracks, or every unlocked track when none are targeted. The right-hand pieces stay linked to each other. Splitting exactly on a cut or in a gap does nothing.
- **Razor tool (C):** cuts the clip you click.
- **Delete:** removes the selected clips and leaves a gap. Transitions on those clips go with them.
- **Ripple Delete (Shift+Delete):** removes the selected clips and closes the gap on the same track.
- **Lift (;):** removes the range between the in and out marks on the targeted tracks and leaves a gap.
- **Extract (' ):** removes the range between the in and out marks, closes the gap, and moves the sync-locked tracks, markers and captions with it. Markers inside the range are deleted.
- **Close gaps:** packs one track from the start. Transitions follow their clips.

Lift and extract need both marks set. Without them you get "set sequence in and out marks first".

## Moving clips

Drag a clip to move it. Hold Ctrl while you drop to insert instead of overwrite: one gap the size of what you're dragging opens on the destination tracks and every sync-locked track. Clips can't move before the start of the sequence. If the selection would, it stops at zero as a block.

## Linking and grouping

- **Linked** clips (video and its own audio) move, trim and delete together. They have to be on different tracks.
- **Grouped** clips select and move together. Group two or more clips. Grouping clips that are already grouped merges the groups.
- When you copy and paste linked or grouped clips, the copies are linked or grouped with each other, not with the originals.

## Copy, paste and paste attributes

- **Copy and paste:** clips keep their track and their spacing. The first clip lands at the playhead. Razor adds tracks if it needs to. Transitions come along when both their clips were copied.
- **Paste Attributes (Ctrl+Alt+V):** copies one clip's effects onto other clips. Picture effects replace picture effects, sound effects replace sound effects. The target keeps the other kind.

## Source edits: insert, overwrite, append, replace

Open a clip in the source monitor, mark in and out, then:

- **Insert (,):** puts the clip at the playhead and pushes everything after it right, on the target tracks and every sync-locked track. Markers and captions after it move too.
- **Overwrite (.):** puts the clip at the playhead on top of whatever's there.
- **Append:** puts the clip after the last clip in the sequence, as an overwrite. It ignores the sequence marks.
- **Replace:** swaps the source of a clip on the timeline. The clip keeps its timing, speed, effects and position. The source in mark lines up with the clip's first frame. It fails if the new source is too short.

You can also edit a sequence into another sequence. It goes in as a nested clip. A subclip works like a file, but edits can't reach outside the subclip's range.

### Target tracks

Video goes on the lowest targeted video track. Each audio stream goes on the next targeted audio track, in order. With nothing targeted, video goes on V1 and audio on A1, A2 and so on.

## Three-point editing

An edit needs four points: source in and out, sequence in and out. You set any three and Razor works out the fourth.

| You set | Razor does |
|---|---|
| Nothing | Uses the whole source, starting at the playhead. A still is 5 seconds. |
| Source in and out | Places that range at the playhead. |
| Source in and out, sequence out | Backtimes: the clip ends at the sequence out. If that would start before zero, the head is cut off. |
| Sequence in and out, one source mark | Takes the length from the sequence marks. A source out alone backtimes the source. |
| All four | Ignores the source out by default. |

When the marks don't fit the media you get "not enough media before the out mark", "not enough media after the in mark" or "too short".

**Fit to Fill** is the four-point edit: it changes the clip's speed so the source range fills the sequence range exactly. It needs both sequence marks.

**Mark Clip (X)** sets the sequence in and out to the clip under the playhead.

**Match Frame (F)** opens the source of the clip under the playhead in the source monitor at the same frame. It picks the topmost visible video clip, then audio. It follows nested sequences down to find the real file.

## Markers

Press M to add a marker at the playhead. Markers can live in three places:

- **Sequence markers** on the timeline ruler.
- **Clip markers** on a clip. They move, split and stretch with the clip.
- **Media markers** on the source file, in source time.

A marker has a name, a note, a color and an optional duration. The kinds are Standard, Chapter, To Do and Beat (beat detection drops these on the music). The colors are Red, Orange, Yellow, Green, Cyan, Blue, Purple, Pink and Gray.

## Title templates

Razor comes with motion graphics templates. Place one, then fill in its fields: a longer name grows its plate, and the whole thing moves and scales as one. Templates live in the project, so they work on another PC.

| Kind | Templates |
|---|---|
| Hooks and social | Hook Text: Slam, Hook Text: Creator Boxes, Follow Prompt, Social Caption: Comment Reply |
| Titles | Chapter Title, Kinetic Word Stack, Split Title: Razor Cut |
| Lower thirds | Lower Third: Glass, Lower Third: J-Cut, Lower Third: Stick Tape |
| Callouts | App Feature Callout, Before and After Labels, Callout: Telestrator, Highlight Bar, Quote Card: Text Message |
| Captions and tags | Date Stamp: Film Camera, Location Tag, Subtitle: Minimal |
| Sports | Score Bug, Player Card: Name and Number, Countdown: Faceoff |
| Mustangs | Mustangs: Game Day, Mustangs: Goal, Mustangs: Final Score, Mustangs: Player Lower Third |
| Endings | End Card: Logo and Handle, Credits Roll |

Fonts: everything installed on Windows, SF Pro, and the bundled Anton and Barlow Condensed.

## Titles, text and shapes

- **Titles** default to SF Pro Display, bold, white, 96 px at 1080p, centered, 90% of the frame wide at most. Each title has an in and an out animation: Fade, Slide Up, Slide Down, Slide Left, Slide Right, Pop, Typewriter or Word by Word. Animations take 400 ms by default. Save a look as a title style and apply it to other titles.
- **Shapes** are a rectangle (with corner radius), an ellipse or a line, with an optional fill and stroke.
- **Generators** (Color Matte, gradients, bars, noise, checkerboard, countdown) are clips that need no media. See `Effects, Color and Audio.md`.

All of these overwrite whatever is on the track where you drop them.

## Adjustment layers

An adjustment layer is an empty clip on a video track. Its effects apply to everything below it while it's there. Use it to grade a whole scene at once, or to zoom or shake several clips together with the Transform effect.

## Captions

Captions sit on caption tracks, not as clips. Build them from the transcript, or import an SRT or WebVTT file.

- The defaults: 42 characters a line, 2 lines, 0.8 to 6 seconds a cue, 17 characters a second. The social preset is tighter: 18 characters a line and at most 2.5 seconds, which reads better on a phone.
- Captions are bold white with a shadow, 64 px on a vertical canvas and 52 px otherwise, sitting at 70% down a vertical frame and 88% down a wide one.
- Three looks: Subtitle, Highlight (the word being spoken lights up) and Word Pop (one word at a time).
- Burn-in is on by default. Turn it off to keep the captions as a separate SRT only.
- Fix a typo and the word timings survive, as long as the number of words stays the same.
- You can split, merge and shift cues. Cues on one track can't overlap.

Insert and extract move captions along with the picture.

## Nesting

Select clips and nest them (compound clip). Razor makes a new sequence with the same settings, moves the clips into it, and puts one nested clip back where they were. Linked audio comes along. Transitions inside the selection go inside. Transitions on the outer edges stay outside.

Inside the nest, tracks are renumbered from the bottom, so clips that were on V2 and V3 land on V1 and V2.

Unnest puts the clips back on the timeline. The nested clip has to be at normal speed, and its own effects are dropped. The inner sequence stays in the project in case you want it again.

A sequence can't be nested inside itself. You can't delete a sequence that's nested somewhere else.

## Multicam

1. Pick the angles (one file per camera). Razor lines them up on a shared clock.
2. Sync them by audio waveform if their start times don't match.
3. Cut the multicam clip into your sequence.
4. Switch angles while it plays. Each switch splits the clip at that point. With audio follow on, the sound switches with the picture. By default the sound comes from the same angle, or the first angle with sound.

An angle with no footage at that moment shows black. **Flatten** turns multicam clips into plain clips trimmed to their files, when you're done switching. Ask AI can also switch angles for you based on who's talking.

## Syncing separate audio

Record sound on a separate recorder? Sync the recorder file to the camera clip by waveform. Razor trims the recorder audio to the overlap, snaps it to frames and links it to the camera clip. You can mute the camera's own audio or replace it.

## Speed

- **Constant speed:** set a percentage. The clip changes length to keep the same source frames. With ripple on, the clips after it on that track move. With it off, the clip is cut where the next one starts.
- **Reverse:** plays the clip backwards.
- **Maintain pitch:** on by default. Sped-up voices keep their pitch. Turn it off for a tape-speed effect. Audio above 16x is muted.
- **Frame blending:** Nearest (default) just picks frames. Blend crossfades neighbouring frames. Optical Flow builds new in-between frames on the render helper, for smooth slow motion.

### Speed ramps

A speed ramp changes speed inside one clip. Add ramp points at times on the clip with a speed each: 100% is normal, 0% holds the frame. Each point has an ease: Hold, Linear, Ease In, Ease Out, Ease In and Out, or Bezier.

```
speed:  100% ---.          .--- 100%
                 \        /
                  `-30%--'
```

The clip keeps its length unless the ramp runs out of media, in which case it ends where the media does. Changing one segment's speed changes that segment's length and pushes the later points along, like Premiere. Reverse a ramped clip and the curve plays backwards. Remove the ramp points and the clip goes back to one constant speed (the ramp's average).

### Freeze frames

Freeze frame at the playhead holds that frame for as long as you ask. It inserts the hold, so the rest of the clip and the sync-locked tracks move right. Animation on the clip freezes at that moment too.

## Text-based editing

Open the transcript and delete words. Razor cuts the matching picture and sound.

- Deleting words removes from the first deleted word to the next kept word, so the pause after them goes too.
- The cut is made in every clip that uses that part of the file, at any speed, snapped to frames.
- By default only the clip's own track and its linked tracks close up. Music and B-roll stay put. Choose sync-locked ripple if you want those to move as well.
- Captions and markers in the cut go too. Locked clips are skipped.
- Filler words (um, uh, er, ah, hmm and the like) can be removed in one go.

## Scene edit detection

Bring in a rendered video and Razor splits it back into its shots. Run it first as markers (cyan, named "Scene") to check the cuts, then split. It works on clips with speed changes too.

## Auto reframe

Auto reframe turns a wide sequence into vertical or square. It copies the sequence onto the new size, then keys position and scale on each clip so the subject stays in frame. Finding the subject runs on the render helper. The keys are ordinary Transform keyframes: move or delete any of them by hand.

## Voiceover

**Record** a voiceover straight onto the timeline. Razor counts you in (3, 2, 1), records a 32-bit WAV, and names takes `<name> 1.wav`, `<name> 2.wav` and so on. The input meter shows when you clip.

**Generate** one instead: type a script and pick a voice. The render helper speaks it and drops the clip on a free audio track, with word timings, so captions and text editing work on it straight away.

- Voices: Heart (default), Bella, Nicole and Sarah (American female), Michael, Fenrir and Puck (American male), Emma and Isabella (British female), George and Fable (British male).
- Speed from 0.5x to 2x and pitch up or down 6 semitones. It comes out at -16 LUFS.
- A blank line in the script is a paragraph pause. `[pause]` is half a second, and `[pause 1.5s]` sets your own (up to 10 seconds). Put `*stars*` around a word to stress it.
- The first one takes a few minutes while the helper sets up. After that it's quick.

## Smart edits

These are the editing jobs Razor can do for you in one go. Each one shows you a plan first, and applies as one undo step. Ask AI runs most of them from a sentence.

| Smart edit | What it does |
|---|---|
| Remove silences and fillers | Cuts pauses over 0.4 s and filler words, keeping a little room around each word. Never cuts mid-word. |
| Trim to speech | Trims each clip's head and tail to its first and last word, with a quarter second of room. |
| Remove gaps | Closes every empty stretch. |
| Split at scene cuts | Splits clips where the shot changes inside the file. |
| Highlights | Picks the best moments (loud, busy, crowd noise, keywords, your favorites) into a reel of a set length, 30 seconds by default. Opens on the best one if you ask. |
| Hook | Finds the strongest 1 to 3 seconds and moves it to the very start of a reel, then cuts back to the opening. The reel stays the same length. |
| Cut to the beat | Moves cuts onto nearby beats, or builds a montage that changes shot every few beats: faster when the music's loud, slower when it's calm. |
| Remix music | Shortens or lengthens a song to fit, cutting on bar lines with short crossfades so you can't hear the join. |
| Multicam switch | Cuts to whoever is talking, holds each shot at least 2 seconds, adds a reaction shot now and then, and goes wide when nobody's talking. |
| Auto chapters | Splits a long talk into topics by what's said, using pauses and scene cuts, and names each chapter from its key words. Writes chapter markers and a YouTube chapter list ("0:00 Intro"). Chapters are at least 30 seconds. |
| B-roll | Every time a keyword is said ("goal", "drone", a product name), cuts away to footage of it on V2. The picture comes in just before the word while your voice carries on. Shots last 1.5 to 4 seconds, never cover more of the talk than they should, and each piece of footage is used once. |
| J and L cuts | Finds dialogue cuts that chop a word and rolls just the sound cut so the word finishes (L cut) or starts cleanly (J cut). Also suggests the classic dialogue J, where the next speaker's sound comes in a few frames early. Picture doesn't move. |
| Pacing | Shows shots per minute over the edit, the average shot length per chapter, and flags long and static shots. **Tighten** trims shots toward a target length, cutting the longest and stillest hardest, and never cuts a word. |
| Shot match | Groups shots by camera and look and adds Match Color to each group so every camera matches a hero shot. |

## Undo, saving and versions

- **Undo (Ctrl+Z) and Redo (Ctrl+Shift+Z):** up to 500 steps. A step is one whole action: dragging five clips is one undo, and one Ask AI message is one undo no matter how many edits Claude made.
- Saves are atomic. Razor writes a temporary file and then swaps it in, so a crash mid-save never leaves you with a half-written project.
- Autosave keeps timestamped copies every 2 minutes while there are changes, like `Mustangs Reel 2026-12-08 21-14-03-120.razorproj`, and keeps the last 10. Saving something identical to the last version doesn't add one.
- After a crash, Razor offers to bring back every edit since your last save. See `Media and Projects.md` for everything that keeps projects safe.
