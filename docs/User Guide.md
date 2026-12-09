# Razor User Guide

## Getting around

- **Pages** (bottom bar, or Window > Workspaces): Media, Edit, Color, Audio, Export. Each page keeps its own panel layout.
- **Panels**: Window lists every panel. A check means the current page shows it; picking one brings it forward or adds it. Window > Reset Layout puts the page back the way it shipped.
- **Help search**: press F1 or open Help and type. Every menu item and every keyboard command shows up with its shortcut. Up and Down pick, Enter runs it.

## Menus

| Menu | What lives there |
|---|---|
| File | New, Open, Open Recent, Save, Revert, Import, Export, Project Settings |
| Edit | Undo and Redo (named after the step), clipboard, Select All, Keyboard Shortcuts |
| Clip | Speed / Duration, Enable, Link, Group, Nest, Make Subclip, Label, Insert, Overwrite, Nudge |
| Sequence | Sequence Settings, Add Edit, transitions, Lift, Extract, Close Gaps, Snap, tracks |
| Marker | In and Out, markers |
| Titles | New Title, shapes, color matte, adjustment layer, captions |
| Color | The Color page and its panels |
| Audio | The Audio page, the mixer, audio transitions |
| View | Timeline zoom, safe margins, loop playback, Developer |
| Window | Workspaces, panels, Reset Layout, Full Screen |
| Help | Search, Keyboard Shortcuts, this guide, About Razor |

Items shown greyed out are planned and not built yet.

## Ask AI

Describe an edit in plain words ("cut the dead air", "make a 30 second vertical reel") and Ask AI makes it on the timeline. Everything it does in one reply is a single undo step: Undo AI Edit takes it back. The gear in the panel header shows the model and the current conversation. New Chat starts over.

## Status bar

The right side of the status bar shows whether the project is saved. View > Developer > Show Frame Times adds the UI and timeline frame times (also on with `RAZOR_FRAME_TIMES=1`).
