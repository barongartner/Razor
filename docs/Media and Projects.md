# Media and Projects

Organizing footage, finding things, keeping projects safe and tidy, and moving work between Razor and other editors.

## Bins

Bins are folders inside the project. Make as many as you like and nest them. Deleting a bin moves what's in it up a level, so nothing is lost.

iPhone and camera imports make a bin per shooting day for you (`2026-12-05`). See `Getting Started.md`.

## Ratings, labels and notes

- **Favorite** and **Reject** a whole file or just part of it. Mark in and out on a clip in the source monitor, then rate. A moment has one rating at a time. Ask AI never uses rejected moments in a highlights reel, and favorites count extra.
- **Labels** color a file or clip: Red, Orange, Yellow, Green, Cyan, Blue, Purple, Pink or Gray.
- **Notes** are free text on a file. Search finds them.

## Keywords

Tag a whole file, or a range inside it, with keywords like "goal", "interview" or "drone".

- Keywords ignore case. The first spelling you typed is the one shown.
- Ranges of the same keyword that touch or overlap join up. Remove a keyword from part of a range and the range splits around it.
- Every keyword is also a **keyword collection** in the bin, listing everything tagged with it.
- Rename a keyword to one that already exists and the two collections merge. Delete a collection and the keyword comes off every file.

## Smart bins

A smart bin fills itself from a rule: by type, rating, label, keyword, audio role or text, and combinations of these (all of them, or any of them). It updates as you work. "All favorites", "Every interview clip" and "Music" are good ones to make.

## Audio roles

After import, Razor tags each file's sound as **dialogue**, **music**, **effects** or **ambience**. A clip with talking over music counts as dialogue. Smart bins can collect by these tags, and you can change a tag by hand.

Separately, audio tracks and clips can have **roles** for mixing and stems, like Final Cut: Dialogue, Music and Effects are built in, and you can add your own and subroles such as "Dialogue: Interview". A clip without its own role takes its track's role. A clip with neither counts as Dialogue.

## Finding footage

The search box in the media bin looks in names, notes, file names, markers and transcripts. Every word you type has to match.

**Footage search** goes further: type "goalie save", "crowd" or "close-up of a phone" and it finds the shots that show it, plus places where it's said. Put a phrase in quotes to search only what's said. Results can be narrowed by shot size (close-up, medium, wide) and by people (none, one, two, group, crowd). Indexing runs on the render helper after import.

## Subclips

Mark in and out on a source and choose **Clip > Make Subclip**. It shows up in the bin as "<name> Subclip". Edits from a subclip can't reach outside its range.

## Auditions

An audition holds several takes in one timeline slot, like Final Cut. The timeline shows the active take, and you flip through the others to compare them in context.

- **Add to Audition:** add a clip from the timeline or the bin as another take.
- **Duplicate as Audition:** copy the active take to try a variation, like a different grade.
- **Switch** takes, or step to the next or previous one. Switching keeps the slot's start, track, links and groups. A longer take only grows as far as the next clip, so it never covers a neighbour.
- **Finalize Audition** keeps the take that's showing and throws the rest away.

## Effect presets

Save a clip's effects (or a few of them) as a named preset and apply it to other clips.

- A preset is for picture or for sound, depending on where you saved it from.
- **Append** adds the preset's effects after the clip's own. **Replace** removes the clip's effects of that kind first.
- Transform, opacity, volume and pan are only included if you ask. They replace the clip's values rather than doubling up.
- Keyframes fit the new clip by anchoring to its in point, its out point, or scaling to its length.
- Saving under an existing name replaces that preset.

## Track folders and groups

- A **folder** holds tracks (and other folders), collapses to one row, and passes its mute, solo and lock down to everything inside.
- A **group** is a set of tracks whose mute, solo and lock move together. Groups don't nest.
- Deleting a folder keeps its tracks.

## Sequence index

A searchable list of everything in a sequence: clips, nested and multicam clips, titles, shapes, generators, adjustment layers, transitions, markers, caption cues and keywords. Filter by text, kind, role, label, track, time range, or enabled clips only. Click a row to jump there. It's the fastest way to find "every title" or "every clip from the drone".

## Compare and merge sequences

Pick two sequences and Razor lists what's different, track by track: clips added, removed or changed (position, length, source, speed, effects and so on), plus transitions and markers. Tick the changes you want and merge them into the first sequence. Use it when you've tried an idea on a duplicate and want to bring some of it back.

## Keeping projects safe

- **Atomic saves.** A save writes a temp file and swaps it in, so it can't half-happen. If Windows briefly locks the file (antivirus, search indexing, a backup tool), Razor retries for a few seconds and leaves the file untouched if it can't.
- **Backup.** The previous good save stays as `<name>.razorproj.bak`.
- **Crash recovery.** Every edit is written to a journal as you work. After a crash, Razor offers to bring back everything since your last save, listing the edits by name. Say no and the journal is deleted.
- **Autosave** every 2 minutes while there are changes, keeping the last 10.
- **Damaged files open anyway.** Razor keeps everything it can read and tells you what it left out, fixed or kept. If the main file can't be read at all, the backup opens.
- **Files from a newer Razor** open read-only, so an older Razor can't damage them.
- **Repair runs on every open.** Overlapping clips, duplicate ids, impossible times and broken transitions get fixed quietly, and the fixes are listed.

## Unused and duplicate media

- **Remove unused media** takes files no sequence uses out of the project. It never deletes anything from disk.
- **Merge duplicates** finds the same file imported twice and moves every clip to one copy, keeping markers, notes, ratings, proxies and analysis.

## The project manager

The project manager copies, trims, archives and cleans up. It never moves, changes or deletes your originals, and never overwrites a file. Copies are written under a temporary name and renamed when done, so a cancel leaves nothing half-written, and running it again skips what's finished.

### Collect Files and Copy

Copies the project and every file it uses into one folder, ready to move to another drive or PC:

```
<Destination>\
  <Name>.razorproj
  Media\
  Proxies\
  Assets\        (LUTs)
  Cache\         (analysis and AI masks)
```

### Consolidate and Trim

Like Collect, but copies only the parts of each file you use, plus a second of handles. Use it to shrink a project before archiving.

- Ranges closer than 2 seconds share one file. A file used in far-apart places becomes `Clip 1.mov`, `Clip 2.mov`.
- If trimming would save under 20%, the whole file is copied instead.
- Trimming copies the stream without re-encoding when it can. Otherwise it can transcode, on the render helper, to ProRes 422 HQ, ProRes 422, DNxHR HQ, DNxHR HQX or H.264.
- Razor shows a plan first: how many files, how big now, how big after, and any warnings (missing files, files that can't be trimmed, not enough space).
- Trimmed files get new proxies and new analysis when they're needed. AI masks have to be run again.
- With frame check on, Razor compares frames from the trimmed copies with the originals and tells you how many match.

### Archive and restore

**Archive** packs the project and its media, proxies, LUTs and cache into one `.zip` (stored, not compressed, because video doesn't compress) or a folder. A zip needs about twice its size free while it's built.

**Restore** unpacks an archive into a new or empty folder and points every path at the restored files.

### Relink

Razor marks a file missing when it's gone or its size has changed since import. Relink searches folders you pick (up to 16 levels deep) and scores candidates by name, size and folder names. A clear winner is picked for you. Otherwise you choose. You can also allow a match with a different extension, for when a file was converted. See `Troubleshooting.md` for relink errors.

### Space report and Clean

The space report shows what the project uses: media (and how many files are missing), proxies, analysis, AI masks, render previews and leftover temp files, with a total for what's **safe to clean** because Razor can make it again.

Clean removes render previews and leftover temp files by default. Reframe results, proxies and analysis are off by default because they take a while to remake. Try a dry run first. Clean never deletes media or LUTs and never touches anything outside Razor's cache and proxies folders.

## Premiere projects

Open a Premiere `.prproj` and Razor brings across:

- bins, media and subclips (files are looked for where Premiere had them, then next to the project);
- sequences with their settings, tracks with lock, mute, solo, sync lock and targets;
- clips with links, labels and enabled state;
- speed, reverse, frame blending and time remapping;
- Motion, Opacity, blend modes, Crop, Gaussian Blur, flips and Volume, with keyframes;
- cross dissolves, dips and audio crossfades;
- markers, nested sequences, adjustment layers, color mattes and captions;
- Essential Graphics text as titles (font, size, color and position; shadows and backgrounds are approximate);
- your keyboard shortcuts, from a `.kys` file.

What doesn't come across, and gets listed in the import report:

- Lumetri Color (redo the grade on the Color page) and other effects;
- masks (the effect covers the whole frame);
- track volume and pan;
- multicam (comes in as a nested sequence of all angles);
- text animation and graphics without text;
- non-square sequences (imported as square).

The report starts with counts of everything imported. It ends with "Everything came across.", or a list of what wasn't imported and what changed, with where.

## Other editors

Razor reads and writes:

| Format | For |
|---|---|
| FCPXML 1.10 | Final Cut Pro 10.6 and later, DaVinci Resolve 18 and later. |
| Premiere XML (xmeml) | Premiere Pro and older Final Cut. |
| OpenTimelineIO | Anything that speaks OTIO. Razor-only details ride along so a round trip keeps them. |
| CMX 3600 EDL | Old-school conform. One video track, up to four audio. |
| SRT and WebVTT | Captions. |

An imported timeline becomes a new sequence. Missing files come in offline and are listed.

Other editors can't read everything. On export: keyframed transform, opacity and volume go out as their first value, other effects don't go out, nested sequences are flattened, multicam clips go out as their active angle, and captions go as SRT or WebVTT. In an EDL every transition becomes a dissolve.

## Timecode

Timecode is non-drop-frame (`HH:MM:SS:FF`) except at 29.97 and 59.94 fps, where it's drop-frame (`HH:MM:SS;FF`), as in every other editor. You can type either separator. Files keep their own start timecode.
