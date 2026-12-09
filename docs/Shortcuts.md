# Shortcuts

Razor uses Premiere Pro's default keyboard layout. If you know Premiere, you already know these.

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
| Up arrow | Jump to the previous cut. |
| Down arrow | Jump to the next cut. |
| Home | Go to the start. |
| End | Go to the end. |
| Shift+K | Play around the playhead (2 seconds before and after, then return). |
| Ctrl+Shift+Space | Play from in to out. |
| Ctrl+L | Loop playback. |

How J and L behave: each extra press doubles the speed. Pressing the opposite key drops straight to 1x the other way. At 4x and faster Razor shows the nearest keyframe instead of every frame, so it stays smooth. Sound plays up to 8x, then goes quiet.

## Marking

| Key | What it does |
|---|---|
| I | Mark in. |
| O | Mark out. |
| X | Mark the clip under the playhead (sets in and out to it). |
| Ctrl+Shift+I | Clear in. |
| Ctrl+Shift+O | Clear out. |
| Ctrl+Shift+X | Clear in and out. |
| Shift+I | Go to in. |
| Shift+O | Go to out. |
| M | Add a marker. |
| Shift+M | Go to the next marker. |
| Ctrl+Shift+M | Go to the previous marker. |
| F | Match frame: open the source of the clip under the playhead at the same frame. |

## Editing

| Key | What it does |
|---|---|
| , (comma) | Insert the source at the playhead and push everything after it. |
| . (period) | Overwrite the source at the playhead. |
| Ctrl+K | Split the targeted tracks at the playhead. |
| Ctrl+Shift+K | Split all tracks at the playhead. |
| Q | Ripple trim the clip's start to the playhead. |
| W | Ripple trim the clip's end to the playhead. |
| E | Extend the selected edit to the playhead. |
| Delete | Delete, leaving a gap. |
| Shift+Delete | Ripple delete: delete and close the gap. |
| ; (semicolon) | Lift: remove in to out, leave a gap. |
| ' (apostrophe) | Extract: remove in to out, close the gap. |
| D | Select the clip under the playhead. |
| Ctrl+D | Add the default video transition (Cross Dissolve). |
| Ctrl+Shift+D | Add the default audio transition (Constant Power). |
| Ctrl+R | Speed and duration. |
| Ctrl+L | Link or unlink selected clips. |
| Ctrl+G | Group. |
| Ctrl+Shift+G | Ungroup. |
| Shift+E | Enable or disable the selected clips. |
| Alt+Up / Alt+Down | Move the selected clips up or down a track. |
| Alt+Left / Alt+Right | Nudge the selected clips one frame left or right. |
| S | Snapping on or off. |

Ctrl+L does two jobs, as in Premiere: with clips selected it links or unlinks them, otherwise it toggles loop playback.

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
| T | Text |

`Editing.md` explains what each tool does to the clips around it.

## Timeline view

| Key | What it does |
|---|---|
| = | Zoom in. |
| - | Zoom out. |
| \ (backslash) | Zoom to fit the whole sequence. |

## Project and clipboard

| Key | What it does |
|---|---|
| Ctrl+Z | Undo. One Ask AI message is one undo. |
| Ctrl+Shift+Z | Redo. |
| Ctrl+C | Copy. |
| Ctrl+X | Cut. |
| Ctrl+V | Paste (overwrite) at the playhead. |
| Ctrl+Shift+V | Paste insert at the playhead. |
| Ctrl+Alt+V | Paste attributes: copy effects from one clip onto others. |
| Ctrl+A | Select all. |
| Ctrl+Shift+A | Deselect all. |
| Ctrl+N | New project. |
| Ctrl+O | Open a project. |
| Ctrl+S | Save. |
| Ctrl+I | Import. |
| Ctrl+M | Export. |

## Changing shortcuts

Every shortcut can be changed. Custom shortcuts are saved with your settings, not in the project.
