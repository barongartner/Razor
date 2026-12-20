# The Interface

How Razor's window is laid out, what's in each menu, and how to move panels around.

## Pages

Razor has six pages, like Resolve. Switch with the tabs in the middle of the status bar, Window > Workspaces, or Shift+1 to Shift+6.

| Page | Key | For |
|---|---|---|
| Media | Shift+1 | Importing, sorting and searching your footage. |
| Cut | Shift+2 | Cutting a sequence together fast. See `The Cut Page.md`. |
| Edit | Shift+3 | Everything else: trims, effects, keyframes, titles, captions. Laid out like Premiere. |
| Color | Shift+4 | Grading, with wheels, curves and scopes. |
| Audio | Shift+5 | The mixer, meters and audio effects. |
| Export | Shift+6 or Ctrl+M | Presets, settings and the export queue. See `Exporting.md`. |

The Edit page starts with the source monitor, inspector and effects on the top left, the program monitor on the top right, the media bin and markers below, the timeline along the bottom, and Ask AI and captions on the right.

Each page keeps its own layout. Rearrange one and the others stay as they were.

## Menus

The menu bar runs File, Edit, Clip, Sequence, Marker, Titles, Color, Audio, View, Window, Help. Every item shows its shortcut. Grayed-out items aren't built yet.

| Menu | What's in it |
|---|---|
| File | New, Open, Open Recent (your last 12 projects), Save, Save As, Revert to Saved, Import, Export, Project Settings (canvas), Exit. |
| Edit | Undo and Redo (named after the step), Cut, Copy, Paste, Paste Insert, Paste Attributes, Clear, Ripple Delete, Duplicate, Select All, Deselect All, Keyboard Shortcuts. |
| Clip | Speed / Duration, Enable, Link or Unlink, Group, Ungroup, Nest, Make Subclip, Label, Insert, Overwrite, Nudge. |
| Sequence | Sequence Settings (canvas), Add Edit, Add Edit to All Tracks, Add Transition, Lift, Extract, Close Gaps, Ripple Trim Previous and Next Edit, Snap, Linked Selection, Add Video Track, Add Audio Track, Delete Track. |
| Marker | Mark In and Out, Mark Clip, Clear In and Out, Go to In and Out, Add Marker, Go to Next and Previous Marker, Clear Marker at Playhead, the Markers panel. |
| Titles | New Title at the playhead, Shapes (rectangle, ellipse), Color Matte, Adjustment Layer, the Captions panel. |
| Color | The Color page and its panels: Color, Wheels, Curves, Scopes. |
| Audio | The Audio page, the Audio Mixer, Apply Audio Transition. |
| View | Timeline zoom, Safe Margins, Loop Playback. |
| Window | Pages, every panel, Reset Layout, Full Screen, Second Window. |
| Help | Help search, Keyboard Shortcuts, User Guide, About Razor. |

The canvas choices in Project Settings and Sequence Settings are 16:9 HD (1920 x 1080), 16:9 4K UHD (3840 x 2160), 9:16 Vertical (1080 x 1920), 1:1 Square (1080 x 1080) and 4:5 Portrait (1080 x 1350).

**Delete Track** lists each track with how many clips it holds, like "V2 (3 clips)", so you don't delete the wrong one. Locked tracks can't be deleted.

## Help search

Press **F1**, or open the Help menu, and start typing. Razor searches every menu item plus keyboard-only commands like the tools and J/K/L. Each result shows where it lives ("Clip > Label") and its shortcut. Up and Down pick a result, Enter runs it. Items that start with what you typed come first. You'll see up to 12 results.

It's the fastest way to find something when you don't know which menu it's in.

## The status bar

Along the bottom of the window:

- **Left:** messages, like a finished import or an edit that couldn't happen. They fade after 8 seconds.
- **Middle:** the page tabs.
- **Right:** save state: "Saving...", "Edited", "Saved", or "Not saved yet" for a project that's never been saved.

The window title shows the project name with a `*` when there are unsaved changes. The menu bar shows it too, with an amber dot.

To see how fast Razor is drawing, turn on **View > Developer > Show Frame Times** (or set `RAZOR_FRAME_TIMES=1`). The status bar then shows the UI and timeline frame times and your GPU.

## Panels

The panels are Timeline, Program, Source, Media, Inspector, Effects, Ask AI, Audio Mixer, Scopes, Color, Export, Markers, Captions, Keyframes, Wheels, Curves, Transcript, History and Multicam. Open any of them from the Window menu. If it's already on the page it comes to the front. Otherwise it's added to the panel group you last clicked in.

### Moving panels

Drag a panel by its tab. As you drag, the panel under your pointer shows where it'll land:

- **Dock Left, Right, Top or Bottom:** splits that panel in half and puts yours on that side.
- **Add as Tab:** the middle of a panel adds yours as another tab there.
- Over a tab strip, a ghost tab shows the exact slot.

Drop it back where it came from and nothing changes.

### Floating panels

Hold **Ctrl** while you drag a tab, or drag it off the panels, to float it over the page. The floating panel's tab strip is its title bar. Floating panels stay inside Razor's window and are remembered with the page's layout. To put a panel on another monitor, use the second window (below).

### Second window

**Window > Second Window** opens a second Razor window for another monitor. It opens maximized on a monitor the main window isn't on, with the page's most useful panel in it: the Program monitor on Edit, Cut and Export, Scopes on Color, the Audio Mixer on Audio, the Source monitor on Media.

- **Move to Second Window** in a tab's right-click menu sends any panel there. In the second window, **Move to Main Window** sends it back. A panel is in one window at a time.
- Each page keeps its own second-window panels, like its own layout.
- Shortcuts work with either window in front. **F11** with the second window in front makes it full screen on its monitor: good for watching the Program monitor big, or a vertical reel on a monitor turned on its side.
- Close the second window (its X, or **Window > Second Window** again) and its panels go back to the main window.
- Razor remembers which monitor it was on and whether it was maximized or full screen, and opens it the same way next time.
- Drag and drop doesn't cross between the windows: keep the media bin and the timeline in the same one, or use Insert and Overwrite from the Source monitor.

### The tab menu

Right-click a tab for:

- **Close Panel** (or middle-click the tab)
- **Close Other Panels in Group**
- **Float Panel**
- **Undock Panel Group** (on a floating panel: **Dock Panel**)
- **Maximize Panel**
- **Reset Page Layout**

### Maximize

Press **`** (the key left of 1) to fill the window with the panel under your pointer. Press it again to put it back. Good for a big look at the timeline or the program monitor.

### Resizing

Drag the gap between panels. Panels stop at a minimum size so nothing gets squashed to nothing. Double-click a gap to put it back to the page's default split.

When tabs don't fit, a **>>** button lists all of them.

### Reset

**Window > Reset Layout** (or **Reset Page Layout** from a tab's menu) puts the current page back the way it started.

## Ask AI panel

The Ask AI panel shows whether the assistant is Ready, Thinking, or can't be reached (and why). The gear button shows the model and the current conversation. **New Chat** starts a fresh conversation. **Undo AI Edit** takes back Claude's last message. See `Ask AI.md`.

## Settings and autosave

- Your settings live in `F:\Space\Razor\Settings\Settings.json`: recent projects, changed shortcuts, each page's layout, the last page you were on, snapping, linked selection and safe margins.
- **Autosave** writes a copy every 2 minutes while the project has unsaved changes, and keeps the last 10, in the Autosave folder. About Razor shows where that is.
- Closing with unsaved changes asks: Save, Don't Save, or Cancel.

**Help > About Razor** shows the version, your GPU, the preview engine, the fonts Razor found, and where settings and autosaves live. Handy when something's wrong.
