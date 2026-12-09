# Razor User Guide

Razor is a video editor for your PC. It works like Premiere, with Premiere's shortcuts, and it has an Ask AI box where Claude edits the timeline for you. This guide is what **Help > User Guide** opens. Start here.

## A note on this guide

Razor is still being built. The edit engine, effects, audio, import, export and the render helper are done and tested, and this guide describes what they actually do. The app's window is newer, so **anything about the UI is subject to change**: page and panel names, where buttons sit, menu wording, and the export panel's layout. That warning covers every page of this guide, so the other pages don't repeat it. Menu items shown grayed out in the app are planned and not built yet.

## Contents

| Page | Read it for |
|---|---|
| [Getting Started](Getting%20Started.md) | Install, your first project, iPhone import, proxies, a first edit, a first Reel. |
| [The Interface](The%20Interface.md) | Pages, every menu, Help search, the status bar, moving panels around. |
| [The Cut Page](The%20Cut%20Page.md) | The fast way to cut a sequence together. |
| [Editing](Editing.md) | Every tool and edit with diagrams, titles and templates, voiceover, smart edits. |
| [Effects, Color and Audio](Effects,%20Color%20and%20Audio.md) | Every effect, transition, generator, color tool and audio effect, with every setting. |
| [Media and Projects](Media%20and%20Projects.md) | Bins, keywords, search, auditions, keeping projects safe, the project manager, Premiere import. |
| [Exporting](Exporting.md) | Presets, custom settings, the queue, and how exports are checked. |
| [Ask AI](Ask%20AI.md) | What Claude can do on your timeline, prompts that work, undo, Stop and privacy. |
| [The Render Helper](The%20Render%20Helper.md) | What runs on the laundry-room box and what to do when it's off. |
| [Shortcuts](Shortcuts.md) | The full keyboard reference. |
| [Troubleshooting](Troubleshooting.md) | When something doesn't play, open, export, connect or answer. |

## Getting around

- **Pages:** Media (Shift+1), Cut (Shift+2), Edit (Shift+3), Color (Shift+4), Audio (Shift+5) and Export (Shift+6 or Ctrl+M). Switch with the tabs in the status bar or Window > Workspaces. Each page keeps its own panel layout.
- **Panels:** the Window menu lists every panel. A check means the current page shows it. Picking one brings it forward or adds it. Drag a tab to dock it somewhere else, or hold Ctrl to float it. Window > Reset Layout puts the page back the way it shipped.
- **Help search:** press F1 or open Help and type. Every menu item and keyboard command shows up with its shortcut. Up and Down pick, Enter runs it.
- **Saving:** the right of the status bar says whether the project is saved. Projects are `.razorproj` files. Razor autosaves every 2 minutes and can bring back your edits after a crash.

[The Interface](The%20Interface.md) goes through every menu and panel.

## Ask AI

Describe an edit in plain words, like "cut the dead air" or "make a 30 second vertical reel from the best bits", and Claude makes it on the timeline. Everything it does for one message is a single undo step: **Undo AI Edit** or one Ctrl+Z takes it back, and **Stop** rolls back a run in progress. The gear in the panel header shows the model and the current conversation. **New Chat** starts over.

It runs on your own Claude login, and only Razor's tools are switched on. The [Ask AI guide](Ask%20AI.md) has what it can do, prompts that work well, and exactly what leaves your PC.

## Where things are on disk

| What | Where |
|---|---|
| Imported phone and camera media | `F:\Space\Razor\Media` |
| Proxies | `F:\Space\Razor\Proxies` |
| Analysis, search indexes, masks, render previews | `F:\Space\Razor\Cache` |
| Settings, shortcuts, page layouts, export presets | `F:\Space\Razor\Settings` |
| The app | `F:\Space\Razor\App` |

**Help > About Razor** shows the version, your GPU, and the exact settings and autosave folders.
