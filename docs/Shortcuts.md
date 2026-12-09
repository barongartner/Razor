# Shortcuts

Razor uses Premiere Pro's default keyboard layout, plus page keys like Resolve's. If you know Premiere, you already know most of these.

Every shortcut can be changed: **Edit > Keyboard Shortcuts** (Ctrl+Alt+K). Search for a command, click a key to remove it, or click **+** and press a key to add one. A key used by two commands shows in red. **Reset to Premiere** puts everything back. Only the keys you change are saved, in your settings, not in the project.

Can't remember a key? Press **F1** and type what you want to do. Help search finds every menu item and command, shows its shortcut, and runs it when you press Enter.

## Playback

| Key | What it does |
|---|---|
| Space | Play or stop. At the end it starts again from the beginning. |
| L | Play forward. Press again for 2x, 4x, 8x. |
| J | Play backward. Press again for 2x, 4x, 8x. |
| K | Stop. |
| K + tap L | Step one frame forward. |
| K + tap J | Step one frame back. |
| K + hold L | Play forward at quarter speed. |
| K + hold J | Play backward at quarter speed. |
| Right arrow | Step one frame forward. |
| Left arrow | Step one frame back. |
| Shift+Right | Step five frames forward. |
| Shift+Left | Step five frames back. |
| Down arrow | Jump to the next cut. |
| Up arrow | Jump to the previous cut. |
| Home | Go to the start. |
| End | Go to the end. |
| Ctrl+Shift+Space | Play from in to out. |

How J and L behave: each extra press doubles the speed. Pressing the opposite key drops straight to 1x the other way. At 4x and faster Razor shows the nearest keyframe instead of every frame, so it stays smooth. Sound plays up to 8x, then goes quiet. Loop playback is in the View menu and has no key by default.

## Marking

| Key | What it does |
|---|---|
| I | Mark in. |
| O | Mark out. |
| X | Mark the clip under the playhead (sets in and out to it). |
| Ctrl+Shift+X | Clear in and out. |
| Shift+I | Go to in. |
| Shift+O | Go to out. |
| M | Add a marker. |
| Shift+M | Go to the next marker. |
| Ctrl+Shift+M | Go to the previous marker. |
| Ctrl+Alt+M | Clear the marker at the playhead. |

## Editing

| Key | What it does |
|---|---|
| , (comma) | Insert the source at the playhead and push everything after it. |
| . (period) | Overwrite the source at the playhead. |
| Ctrl+K | Add Edit: split the targeted tracks at the playhead. |
| Ctrl+Shift+K | Add Edit to All Tracks. |
| Q | Ripple trim the previous edit to the playhead. |
| W | Ripple trim the next edit to the playhead. |
| Delete or Backspace | Clear: delete, leaving a gap. |
| Shift+Delete or Shift+Backspace | Ripple delete: delete and close the gap. |
| ; (semicolon) | Lift: remove in to out, leave a gap. |
| ' (apostrophe) | Extract: remove in to out, close the gap. |
| Alt+Left / Alt+Right | Nudge the selected clips one frame left or right. |
| Alt+Shift+Left / Alt+Shift+Right | Nudge five frames. |
| Ctrl+D | Add the default video transition (Cross Dissolve). |
| Ctrl+Shift+D | Add the default audio transition (Constant Power). |
| Shift+E | Enable or disable the selected clips. |
| Ctrl+L | Link or unlink the selected clips. |
| Ctrl+R | Speed / Duration. |

## Cut page edits

These are the big buttons on the Cut page. The keys work on every page.

| Key | What it does |
|---|---|
| F9 | Smart Insert: insert the source at the cut nearest the playhead. Never splits a shot. |
| F10 | Append: add the source to the end of the sequence. |
| Shift+F10 | Ripple Overwrite: replace the shot under the playhead. The rest moves to fit. |
| Shift+F9 | Close Up: a scaled copy of the shot on the track above. |
| F12 | Place on Top: put the source on the first free track above, at the playhead. |

## Tools

| Key | Tool |
|---|---|
| V | Selection |
| A | Track Select Forward |
| B | Ripple Edit |
| N | Rolling Edit |
| R | Rate Stretch |
| C | Razor |
| Y | Slip |
| U | Slide |
| H | Hand |
| Z | Zoom |
| T | Type |

`Editing.md` explains what each tool does to the clips around it.

## Edit and clipboard

| Key | What it does |
|---|---|
| Ctrl+Z | Undo. The Edit menu names the step ("Undo Ripple Delete"). One Ask AI message is one undo. |
| Ctrl+Shift+Z or Ctrl+Y | Redo. |
| Ctrl+X | Cut. |
| Ctrl+C | Copy. |
| Ctrl+V | Paste at the playhead. |
| Ctrl+Shift+V | Paste Insert. |
| Ctrl+Alt+V | Paste Attributes: copy effects from one clip onto others. |
| Ctrl+A | Select all. |
| Ctrl+Shift+A | Deselect all. |

## View and windows

| Key | What it does |
|---|---|
| S | Snapping on or off. |
| = or + | Zoom the timeline in. |
| - | Zoom the timeline out. |
| \ (backslash) | Zoom to fit the whole sequence. |
| ` (the key left of 1) | Maximize the panel under the pointer, or restore it. |
| F11 | Full screen. |
| F1 | Help search. |

## Pages

| Key | Page |
|---|---|
| Shift+1 | Media |
| Shift+2 | Cut |
| Shift+3 | Edit |
| Shift+4 | Color |
| Shift+5 | Audio |
| Shift+6 or Ctrl+M | Export |

## Files

| Key | What it does |
|---|---|
| Ctrl+Alt+N | New project. |
| Ctrl+O | Open a project. |
| Ctrl+S | Save. |
| Ctrl+Shift+S | Save As. |
| Ctrl+I | Import media. |
| Ctrl+Alt+K | Keyboard Shortcuts. |

## Different from Premiere

- **Shift+1 to Shift+6 switch pages**, like Resolve. In Premiere they focus panels.
- **On the Cut page, Delete ripples.** It closes the gap, because that page is built for fast cutting.
- **F9, F10, F12** and their Shift versions are the Cut page edits. Premiere doesn't use them.
- **Full screen is F11**, not Ctrl+`.

## Importing Premiere shortcuts

If you've customized Premiere's keys, import your `.kys` file with your Premiere project (see `Media and Projects.md`). Razor takes every shortcut for a command it has.
