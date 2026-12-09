# The Cut Page

The Cut page is for getting a sequence together fast. One viewer, a strip of your clips, big edit buttons and a timeline that always shows the whole edit. No keyframes, effect stacks or track headers: when you need those, go to the Edit page (Shift+3). Both pages edit the same sequence, so you can switch back and forth any time.

Open it with **Shift+2** or the Cut tab in the status bar.

## Layout

- **Media strip (top left):** your clips as thumbnails with their length. Hover over one to skim it. Click to load it in the viewer, double-click to append it to the sequence, or drag it onto the timeline. The **+** button imports more (Ctrl+I).
- **Viewer (top right):** one viewer that switches between **Source**, **Source Tape** and **Timeline**.
- **Timeline bar (middle):** timecode, the sequence name, clip count and length, and the Blade, Ripple Delete, Close Up size, Snapping and zoom buttons.
- **Two timelines (bottom):** the overview on top always fits the whole sequence. The detail timeline below keeps the playhead in the center and moves the clips under it. Scroll, or drag the ruler or an empty lane, to pull the playhead through like tape.

Clicking either timeline switches the viewer to Timeline.

## Source Tape

Source Tape lays every clip in your bin end to end, in bin order, as one long strip. Scrub or play straight through all of it and playback rolls from one clip into the next. It's the fastest way to look through a pile of phone clips: no clicking clip by clip. Mark in and out anywhere on it, then press an edit button.

## Marking and playing

I, O, J, K, L and Space work on whatever the viewer shows: the source in Source or Source Tape, the sequence in Timeline. The buttons under the viewer do the same: Mark In, Go to In, Step Back, Play, Step Forward, Go to Out, Mark Out.

## The edit buttons

| Button | Key | What it does |
|---|---|---|
| **Smart Insert** | F9 | Inserts the source at the cut nearest the playhead, so it never splits a shot. Everything after moves along. |
| **Append** | F10 | Adds the source to the end of the sequence. |
| **Ripple Overwrite** | Shift+F10 | Replaces the shot under the playhead with the source. The rest of the sequence moves to fit the new length. |
| **Close Up** | Shift+F9 | Punches in: puts a scaled-up copy of the shot on the track above, with no sound. It covers the in to out marks if the playhead is between them, or to the end of the shot. Pick the zoom in the timeline bar: 125%, 150% (default), 175% or 200%. |
| **Place on Top** | F12 | Puts the source on the first free track above, at the playhead. Use it for B-roll over talking. |

Smart Insert is the amber one: it's the edit you'll use most. After any of these the playhead jumps to the end of what you added, so you can keep going. Without a clip loaded the buttons tell you to "Pick a clip in the media strip first".

## How editing feels different here

The Cut page ripples by default, because that's what you want when you're building an edit:

- **Delete** removes the shot and closes the gap. With nothing selected it removes the shot under the playhead on the main track, sound included.
- Removing a shot on the main track takes that time out of every sync-locked track too, so B-roll and music stay in place relative to the story. Deleting a B-roll clip only closes up its own track.
- **Dragging a clip's edge** ripples.
- **Dropping a clip onto another clip** on the same track swaps them. Hold Alt to do a normal move instead.
- **Blade** (Ctrl+K) splits at the playhead, and **Ripple Delete** (Shift+Delete) works as everywhere else.

These keys work on every page, but only the Cut page makes Delete ripple.
