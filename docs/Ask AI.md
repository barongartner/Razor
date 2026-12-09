# Ask AI

Type what you want in the Ask AI box and Claude edits the timeline. It uses the same edits you do: cuts, trims, moves, speed, volume, text, color, captions. It can't do anything you couldn't do by hand, and one Ctrl+Z takes back everything it did for a message.

## The panel

The Ask AI panel sits on the right of the Edit page. Type in the box and press Enter to send (Shift+Enter for a new line).

- The header says **Ready**, **Thinking...**, or **Can't reach the assistant** with the reason.
- While Claude works, each step shows as one line, like "split at 4.50s" or "ripple delete 3 ranges (2.10s)". Click a line to see exactly what it did.
- Clips Claude touched light up on the timeline.
- Claude finishes with one line per change, like "Cut 6 silences (4.2 s), now 38.5 s long."
- **Stop** ends the run and rolls back what it did.
- **Undo AI Edit** takes back Claude's last message.
- **New Chat** starts a fresh conversation.
- The gear button shows which model is answering and which conversation you're in.

Claude knows where your playhead is, what's selected and where your in and out marks are, so "this clip", "here" and "between the marks" work.

## What Claude can see

Claude doesn't guess from file names. It reads what Razor knows about your footage:

- **The project:** every sequence, track, clip, effect, marker and caption track.
- **Transcripts:** every word said, with its time. Claude can search them for words or phrases.
- **Silences, scene cuts, beats and loudness** for each file.
- **Real frames.** Claude looks at any moment of any clip, so it sees what it's cutting. It looks at up to 8 frames at a time, small (480 px wide) unless it needs detail.
- **Footage search:** shots by what's on screen ("goalie save", "crowd") or by what's said.
- **The effects list,** with every setting, and the title templates and voices you have.

Silences, beats and loudness are worked out on your PC after import. Transcripts, scene cuts and the search index come from the render helper. If something isn't ready yet, Claude says so instead of guessing. See `The Render Helper.md`.

## What Claude can do

**Cut and arrange:** add clips, split, trim (normal, ripple or roll), ripple delete, lift, move, slip, slide, nest, close gaps, split at scene cuts, trim each clip to its first and last word.

**Speed:** change speed, reverse, freeze frames, rate stretch.

**Effects and color:** add and remove effects, change any setting, set keyframes, add transitions, change the canvas.

**Sound:** set volume, fade, duck music under talking, normalize loudness, Enhance Speech, isolate the voice from the background, remix a song to a length, cut to the beat.

**Titles and graphics:** add and edit titles and shapes, place and fill title templates (lower thirds, score bugs, end cards and the rest).

**Captions:** build captions from the transcript in three looks (subtitle, highlight, word pop), and restyle them.

**Smart edits:** remove silences and filler words, make a highlights reel of a set length, switch multicam angles to whoever's talking, reframe a sequence or clip to vertical or square, mask a person or object.

**Voiceover:** write or take your script and generate a voiceover in one of the built-in voices.

**Markers and export:** add markers (including chapters), and export the timeline as FCPXML, EDL, OTIO, Premiere XML, SRT or WebVTT.

Many edits can go in as one all-or-nothing batch. If any part fails, nothing in the batch is applied.

Jobs that run on the render helper (voiceover, masks, Enhance Speech, Isolate Voice) can take a minute. The original keeps playing until they're done.

## Prompts that work well

Be specific about the result, not the steps. Claude works out the steps.

**"Cut the dead air."**
Removes silences and filler words (um, uh, er and the like). It never cuts mid-word and leaves a little room around each word so it doesn't sound choppy. Weak fillers like "like", "so" and "you know" are cut only when they're clearly filler. Ask "what would you cut?" first and Claude does a dry run: it lists the cuts without making them.

**"Make a 30 second vertical reel from the best bits."**
Picks short moments (about 1.5 to 5 seconds each) using loudness, crowd noise, motion, scene changes, keywords and your favorites, then assembles them on a 9:16 canvas. Clips you've marked as rejects are never used. Add "start with the best one" if you want a hook first.

**"Add captions."**
Builds captions from the transcript. The default subtitle look shows about 7 words at a time. Ask for "highlight the current word" (4 words, the spoken one in yellow, upper case) or "word pop" (one word at a time) for reels. Captions are burned in unless you say otherwise.

**"Duck the music when I'm talking."**
Writes volume keyframes on the music so it drops 12 dB under speech (down in 0.3 s, back up in 0.6 s) and stays down through pauses under a second. Say "duck it more" for busy music under quiet speech.

**"Put a title at the start that says Mustangs vs Eagles."**
Adds a 3 second title over the start, SF Pro Display bold, fading in and out. Follow up with "make it bigger", "slide it in", or "use the Hook Text: Slam template instead".

**"Tighten the cuts on the beat."**
Moves each cut to the nearest beat (preferring downbeats), as long as it doesn't have to move it far. "Cut a montage to this song" builds a new edit that changes shots every few beats.

**"Find every shot of a goalie save."**
Searches the footage by what's on screen, looks at the matches to check them, and puts markers on each one or lays them on the timeline. Say which you want.

**"Make this vertical."**
Auto reframes: makes a 9:16 copy of the sequence that follows the people in each shot, and switches to it. Your wide version stays as it was.

**"Clean up my voice and get it to -14 for Instagram."**
Adds Enhance Speech to the talking clips, then normalizes the mix to -14 LUFS as the last step.

**"Read this as a voiceover: ..."**
Generates the voiceover on the render helper and puts it on a free audio track. Name a voice ("use George") or ask what voices there are.

**"Add a lower third for Jake Miller, number 12."**
Places the Mustangs: Player Lower Third template and fills in the name and number.

**"Match the color of these shots to the first one."**
Select the shots first. Claude looks at the reference and grades the others toward it with Match Color. You can lower the amount afterwards.

**Follow-ups work.** Each project keeps its own conversation with Claude, even after you close Razor, so "now make it shorter" or "undo the second title" knows what came before.

## Undo

**Everything Claude does for one message is one undo step.** Ten cuts and a title is still one Ctrl+Z, and the Edit menu shows it as "Undo Ask AI: ...". Clips Claude touched light up on the timeline, and the panel lists each change in one line, so you can see what it did before you decide.

You can keep editing while Claude works. Its edits go on top of whatever is current, not a stale copy, and your own edits stay separate undo steps.

## Stop

Press **Stop** to end a run. Whatever Claude had done for that message is rolled back as one step, so you never get a half-done edit. The panel says "Stopped. This turn's edits were rolled back." Claude is told too, so your next message starts from the real timeline.

## Privacy and cost

- Ask AI runs Claude on **your own Claude login** (your Max plan). There's no API key and no per-message bill. It counts toward your plan's usage limits, and long sessions with lots of frame looks use more.
- Claude only gets Razor's tools. Its usual tools (files, shell, web) are switched off, so it can touch the timeline and nothing else on your PC.
- **Nothing is uploaded except what Claude reads through those tools:** your messages, project details, transcripts, analysis numbers, and the frames it chooses to look at. Frames go out at 480 px wide unless it asks for detail, and never wider than 768. Your media files themselves never leave the PC (or the helper).
- Razor's tool server only listens on this PC, behind a random password, so nothing else on the network can drive it.
- The conversation (including the frames Claude looked at) is kept by Claude Code under `%USERPROFILE%\.claude\projects`, so it can pick up where you left off. **New Chat** starts over.
- Your global Claude settings, memory and hooks stay out of Razor's runs.

## When it doesn't work

See `Troubleshooting.md`, under "Ask AI not responding".
