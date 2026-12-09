# Ask AI

Type what you want in the Ask AI box and Claude edits the timeline. It uses the same edits you do: cuts, trims, moves, speed, volume, text, color, captions. It can't do anything you couldn't do by hand, and one Ctrl+Z takes back everything it did for a message.

## What Claude can see

Claude doesn't guess from file names. It reads what Razor knows about your footage:

- **The project:** every sequence, track, clip, effect and marker.
- **Transcripts:** every word said, with its time.
- **Silences, scene cuts, beats and loudness** for each file.
- **Real frames.** Claude can look at any moment of any clip, so it sees what it's cutting.
- **Footage search:** find shots by what's on screen ("goalie save", "crowd", "close-up of a phone") or by what's said. Put a phrase in quotes to search only what's said.

Transcripts, scene cuts, beats, search indexes and the rest are worked out on the render helper in the background after import. If the helper is off, Claude has less to go on. See `The Render Helper.md`.

## What Claude can do

- Add, split, trim, move and delete clips, and ripple delete.
- Change speed, volume, fades and crossfades.
- Duck music under talking.
- Add and style titles.
- Set position, scale, crop and the canvas (vertical, wide, square, 4:5).
- Grade color and match shots to each other.
- Build captions from the transcript.
- Add markers.
- Run the smart edits: cut silences and filler words, pick highlights, cut to the beat, remix music to length, switch multicam angles by who's talking, and clean up gaps.
- Do many edits at once as one batch.

## Prompts that work well

Be specific about the result, not the steps. Claude works out the steps.

**"Cut the dead air."**
Removes silences and filler words (um, uh, er and the like). It never cuts mid-word and leaves a little room around each word so it doesn't sound choppy. Weak fillers like "like", "so" and "you know" are cut only when they're clearly filler.

**"Make a 30 second vertical reel from the best bits."**
Picks short moments (about 1.5 to 5 seconds each) using loudness, crowd noise, motion, scene changes, keywords and your favorites, then assembles them on a 9:16 canvas. Clips you've marked as rejects are never used. Add "start with the best one" if you want a hook first.

**"Add captions."**
Builds captions from the transcript in the social style: short lines, one or two words at a time on screen. Ask for "word pop" or "highlight the current word" for those looks.

**"Duck the music when I'm talking."**
Writes volume keyframes on the music track so it drops 12 dB under speech and comes back up in the pauses. Say "duck it more" for busy music under quiet speech.

**"Put a title at the start that says Mustangs vs Eagles."**
Adds a title clip over the first seconds. Follow up with "make it bigger", "slide it in", or "use the same style as last time".

**"Tighten the cuts on the beat."**
Moves each cut to the nearest beat (preferring downbeats), as long as it doesn't have to move it far. "Cut a montage to this song" builds a new edit that changes shots every few beats.

**"Find every shot of a goalie save."**
Searches the footage by what's on screen, looks at the matches to check them, and puts markers on each one or lays them on the timeline. Say which you want.

**"Match the color of these shots to the first one."**
Select the shots first. Claude measures the reference frame and adds Match Color to the others. You can lower the amount afterwards.

**Follow-ups work.** Each project keeps its own conversation with Claude, so "now make it shorter" or "undo the second title" knows what came before.

## Undo

**Everything Claude does for one message is one undo step.** Ten cuts and a title is still one Ctrl+Z. Clips Claude touched light up on the timeline, and the panel lists each change in one line, so you can see what it did before you decide.

You can keep editing while Claude works. Its edits go on top of whatever is current, not a stale copy, and your own edits stay separate undo steps.

## Stop

Press **Stop** to end a run. Whatever Claude had done for that message is rolled back as one step, so you never get a half-done edit.

## Privacy and cost

- Ask AI runs Claude on **your own Claude login** (your Max plan). There's no API key and no per-message bill. It counts toward your plan's usage limits, and long sessions with lots of frame looks use more.
- Claude only gets Razor's tools. Its usual tools (files, shell, web) are switched off, so it can touch the timeline and nothing else on your PC.
- **Nothing is uploaded except what Claude reads through those tools:** project details, transcripts, analysis numbers, and the frames it chooses to look at. Frames go out small (about 480 px wide) unless it asks for detail. Your media files themselves never leave the PC (or the helper).
- Your global Claude settings, memory and hooks stay out of Razor's runs.

## When it doesn't work

See `Troubleshooting.md`, under "Ask AI not responding".
