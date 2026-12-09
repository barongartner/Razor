# Razor - Design

The look of Razor: the mark, the app icon, the colors, type, spacing and icons. Every value here is final unless this file changes, and the shell, the timeline and every panel draw from it. If code and this file disagree, this file wins and the code gets fixed (or this file gets edited on purpose, in the same commit).

Assets live in `assets/` and are rendered by `bash assets/build-assets.sh` (needs the resvg CLI in `F:\Space\cargo\bin` and Python with Pillow). The PNGs and .ico files are committed, so building the app never needs either tool.

## The mark

**The split edit.** Two tracks, picture on top and sound underneath, running off both sides of the tile like a timeline seen through a window. The outgoing shot is steel, the incoming shot is amber, and the cut between them is stepped: the incoming sound starts before its picture. That's a J-cut, the most common cut in any real edit, and the stepped seam is what a razor cut actually looks like on a timeline. No blade, no clapperboard, no play triangle, no film strip.

Three directions were drawn first (`assets/brand/directions.png`, each at 256, 32 and 16 px):

| Direction | What | Verdict |
|---|---|---|
| A. Split edit | Two tracks cut at staggered points, outgoing steel, incoming amber | **Picked.** It's the only one that could only belong to a video editor, and two-tone stripes still read at 16 px. |
| B. Sliced R | Heavy R cut on the blade angle, lower half slid along the cut | The safe monogram. The slice vanishes at 16 px and sliced-letter logos are everywhere. |
| C. Seam | Two-tone tile split by a tapered kerf | Strong at 16 px but reads as a before/after compare button, which an editor already has. |

A's first draft had four free-floating rounded blocks and read as a layout or dashboard icon. The final version runs the tracks off the edges of the tile, so the only edges you see are the cuts.

Files:

| File | What |
|---|---|
| `assets/brand/app-icon.svg` | 256 master, used for 48 px and up |
| `assets/brand/app-icon-32.svg` | Pixel-fitted on a 32 grid, used for 32 and 40 px |
| `assets/brand/app-icon-24.svg` | Pixel-fitted on a 24 grid, used for 24 px (the Windows 10 taskbar at 100%) |
| `assets/brand/app-icon-16.svg` | Pixel-fitted on a 16 grid, used for 16 and 20 px |
| `assets/brand/mark.svg` / `mark.png` | The mark alone on transparent, for placing on dark UI (welcome screen, empty timeline) |
| `assets/brand/wordmark.svg` | "razor" drawn as paths (no font needed); the z's diagonal is the amber cut |
| `assets/brand/logo-lockup.svg` / `.png` / `@2x.png` | Icon plus wordmark, for dark backgrounds |
| `assets/brand/logo-lockup-light.svg` / `.png` / `@2x.png` | The same with dark letters, for light backgrounds (a README in light mode) |
| `assets/brand/directions/*.svg`, `directions.png` | The three directions the mark was picked from, next to the final |
| `assets/brand/doc-icon.svg`, `-32`, `-24`, `-16` | The .razorproj project file icon, same four masters |
| `assets/brand/about.svg` / `.png` / `@2x.png` | About dialog art, 640x360. The app draws version and credits in the empty block at x 48 to 280, y 240 to 330 |
| `assets/brand/ui-reference.svg` / `.png` | Every token below drawn as an editor window, for checking colors together |
| `assets/app/razor.ico` | App icon: 16, 20, 24, 32, 40, 48, 64, 256 |
| `assets/app/razor-project.ico` | .razorproj document icon, same sizes |
| `assets/app/razor-<n>.png` | App icon PNGs, 16 to 512 (window icon: `razor-256.png`) |

There's no splash screen on purpose: Razor has to open in under a second, and a splash that flashes for 300 ms is worse than none.

Rules:

- The tile is always `#16181D` with the steel and amber pieces. Never recolor the pieces, never put the mark on a gradient, never add a glow or shadow.
- On dark UI the mark can sit without its tile (`mark.svg`). On light backgrounds keep the tile.
- Clear space around the tile: a quarter of its width on every side.
- Smallest sizes: tile 16 px, wordmark 12 px tall (x-height).
- The 16, 24 and 32 px icons are hand-fitted masters, not downscales. Don't regenerate them from the 256.

## Color

Neutrals are a cool steel gray (hue about 225, very low saturation) so the warm accent and the clip colors carry all the color in the window. Everything is flat: no gradients, no shadows on panels.

### Surfaces

| Token | Hex | Use |
|---|---|---|
| `bg.app` | `#0E0F12` | Window background, the 2 px gutters between panels, title bar |
| `bg.panel` | `#16171B` | Panel bodies: bin, inspector, effects, Ask AI |
| `bg.raised` | `#1D1F24` | Panel headers, tab strips, toolbars, timeline ruler, track headers |
| `bg.control` | `#25272D` | Buttons, text fields, sliders, dropdowns at rest |
| `bg.hover` | `#2D3037` | Hovered control or row |
| `bg.active` | `#363A42` | Pressed control, open dropdown |
| `bg.popover` | `#202227` | Menus, popovers, tooltips, dialogs |
| `bg.viewer` | `#0A0B0D` | Monitor surround |
| `bg.letterbox` | `#000000` | Inside the monitor, outside the canvas |
| `timeline.lane` | `#131418` | Track lanes |
| `timeline.lane-target` | `#171920` | Lane of a targeted track |

### Borders

| Token | Hex | Use |
|---|---|---|
| `border.subtle` | `#24262C` | Hairlines between rows and lanes, panel header bottom edge |
| `border.default` | `#31343B` | Control outlines, popover and dialog border |
| `border.strong` | `#454952` | Slider track, splitter on hover, scrollbar thumb on hover |

### Text

| Token | Hex | On `bg.panel` | Use |
|---|---|---|---|
| `text.primary` | `#E8E9EC` | 14.7:1 | Names, values, menu items |
| `text.secondary` | `#A9ADB7` | 8:1 | Labels, panel tabs at rest, timecode readouts that aren't live |
| `text.tertiary` | `#737884` | 3.9:1 | Hints, placeholder text, ruler numbers |
| `text.disabled` | `#4C5059` | 2.2:1 | Disabled controls only |
| `text.on-accent` | `#1A1206` | 9.2:1 on accent | Labels on amber buttons |
| `text.on-clip` | `#F4F5F7` | 4.4:1 or better on every clip color | Clip names and badges |

### Accent: Temper

| Token | Hex | Use |
|---|---|---|
| `accent` | `#F2A93B` | Playhead, selection, focus, primary buttons, active tool, live timecode |
| `accent.hover` | `#F7BA5C` | Hovered primary button |
| `accent.pressed` | `#D9922A` | Pressed primary button |
| `accent.muted` | `#392E20` | Selected row background in lists and the bin |
| `accent.wash` | `#F2A93B` at 12% | Marquee fill, drop target highlight |

Why amber: a razor's edge is tempered until the steel turns straw colored, and that straw is the cut line in the mark. It also sits opposite the blue video clips on the color wheel, so the playhead and selection never get lost on the timeline. Premiere is blue and purple, Final Cut is purple, Resolve is red-orange; this is none of them.

### Clip types

A clip is drawn as a body with a 16 px name strip on top. The strip is the lighter value. Clips with a label use the label's clip color instead (below).

| Type | Body | Name strip | Extra |
|---|---|---|---|
| Video | `#3D6FA8` | `#4E82BD` | Thumbnails fill the body |
| Audio | `#287A5B` | `#33906C` | Waveform `#8EDDBB` |
| Title / text | `#9152B0` | `#A566C4` | |
| Adjustment | `#676C7A` | `#7A7F8E` | 45 degree hatch, `#FFFFFF` at 6%, 6 px apart (no media behind it) |
| Nested sequence | `#AE4F6E` | `#C26383` | |
| Generator | `#75695A` | `#877B6B` | Solid, gradient, bars, noise. Warm taupe so it never reads as a Yellow or Green label |
| Caption | `#2F7682` | `#3A8A97` | |
| Offline / missing media | `#5A1F22` | `#7A2A2E` | Name in `text.on-clip`, "Media offline" badge |

Disabled clips: body and strip at 35% opacity, name in `text.tertiary`.

### Labels

These match `razor_core::Label`. `Swatch` is for chips, bin dots, marker heads and the label menu. `Clip` is the body color when a clip carries that label; it's darker so white names stay readable.

| Label | Swatch | Clip |
|---|---|---|
| None | (no chip) | clip type color |
| Red | `#F0524A` | `#C0443F` |
| Orange | `#F5893A` | `#AD5A1C` |
| Yellow | `#F2D43D` | `#85700F` |
| Green | `#5CCB5F` | `#3D7D3A` |
| Cyan | `#3FC9DB` | `#2A7A87` |
| Blue | `#5B8DEF` | `#3D66B8` |
| Purple | `#A879F0` | `#7A4FB8` |
| Pink | `#F06BB4` | `#B04A85` |
| Gray | `#9AA0AB` | `#5F646F` |

### Timeline marks

| Token | Value | Use |
|---|---|---|
| Selected clip | 2 px `accent` border inside the clip, then a 1 px `#0E0F12` line inside that, body mixed 10% toward white | The dark line keeps the border readable on Yellow and Orange clips |
| Marquee | fill `accent.wash`, 1 px `accent` border | |
| Playhead | 2 px `accent` line through every track, centered on a whole pixel, with a 1 px `#0E0F12` at 45% hairline on each side; head on the ruler is a 14 x 20 px pentagon pointing down (the last 7 px taper to the point), `accent` fill with a 1 px `#0E0F12` rim at 60% | Never animated or faded. The monitors' scrub bars and the timeline navigator use the same 2 px line |
| Skimmer | 1 px `#FFFFFF` at 35% | Hover scrub line, if skimming is on |
| Snap line | 1 px `#7CD8FF`, full height, with 5 px triangles at the ruler and the bottom | Only while dragging. Ice blue so it can't be mistaken for the playhead or skimmer |
| In/out on the ruler | band between in and out: `accent` at 30%; in and out marks are 2 px `accent` brackets, 10 px tall | |
| In/out on the tracks | `#FFFFFF` at 3% over the lanes between in and out | |
| Edit point under the cursor | 2 px `accent` bracket on the side being trimmed | Matches the Ripple and Roll icons |
| Keyframe | 9 px diamond, `#E8E9EC`, selected `accent`; on clips add a 1 px `#0E0F12` outline | |
| Marker | `marker-filled` glyph at 10 px, label swatch color; default marker is Green | |
| Ask AI change | 1 px `#8FB4FF` outline plus a 3 px outer glow at 35%, fades out over 4 s | Clips Claude touched. Periwinkle is Claude's color in Razor and nothing else uses it |
| Ask AI spark | `ai-spark` glyph in `#8FB4FF` | Panel header and the composer's send button |

### Meters

| Token | Hex | Range |
|---|---|---|
| `meter.green` | `#3CCB6E` | below -12 dBFS |
| `meter.yellow` | `#E8D13A` | -12 to -3 dBFS |
| `meter.red` | `#F0453F` | -3 to 0 dBFS, and the latched clip light above the meter |
| `meter.off` | `#1F2125` | Unlit segments |
| `meter.bg` | `#0A0B0D` | Meter well |
| `meter.peak` | `#E8E9EC` | Peak hold line, holds 1.5 s |
| LUFS target | 1 px `accent` | The -14 LUFS line on the loudness meter |

Segments are 2 px tall with 1 px gaps. Meters are 6 px wide per channel in track headers, 10 px in the mixer.

### Status

| Token | Hex | Use |
|---|---|---|
| `status.error` | `#F0453F` (text `#FF6B64`) | Failed export, missing media, errors in Ask AI |
| `status.warning` | `#E8D13A` | Dropped frames, proxy still rendering |
| `status.success` | `#3CCB6E` | Export done, analysis done |
| `status.info` | `#6FA8FF` | Helper job running, tips |

## Type

| Token | Size / line (px) | Weight | Font | Use |
|---|---|---|---|---|
| `micro` | 10 / 12 | Medium | SF Pro Text | Ruler numbers, badges, durations on clips |
| `small` | 11 / 14 | Regular | SF Pro Text | Clip names, list rows, track names, inspector labels |
| `body` | 12 / 16 | Regular | SF Pro Text | Default: menus, buttons, fields, Ask AI messages |
| `strong` | 12 / 16 | Semibold | SF Pro Text | Primary buttons, active panel tab |
| `title` | 13 / 18 | Semibold | SF Pro Text | Panel titles, inspector section headers |
| `heading` | 15 / 20 | Semibold | SF Pro Text | Dialog titles, page tabs (Media, Cut, Edit, Color, Audio, Export) |
| `display` | 22 / 28 | Semibold | SF Pro Display | Empty states, welcome screen |
| `tc.large` | 18 / 22 | SemiBold | Cascadia Mono | Monitor timecodes; the program monitor's live timecode is `accent` |
| `tc.small` | 11 / 14 | Regular | Cascadia Mono | Timeline readout, durations in lists, the inspector's time fields |

- SF Pro Text below 20 px, SF Pro Display at 20 px and up (Apple's own split).
- Timecode is always monospaced so digits don't jitter while playing. egui doesn't apply OpenType features, so SF Pro's tabular figures aren't reachable; that's why timecode uses Cascadia Mono.
- Sizes are egui points; at Baron's 100% scaling a point is a pixel.
- Never below 10 px. Never bold body text for emphasis; use `text.primary` against `text.secondary` instead.

### Font licensing

- **SF Pro** (`F:\Space\SF Pro Fonts`): Apple's license only covers making mockups of interfaces for Apple's own platforms, and it forbids redistributing the font. So Razor may load it at runtime from that folder on Baron's PC, for his own use, and nothing more: never commit the .otf files, never `include_bytes!` them (that bundles them into the exe), never copy them into the release folder.
- **Fallback order at startup:** SF Pro Text and Display from `F:\Space\SF Pro Fonts` if the folder exists, then Segoe UI from `C:\Windows\Fonts` (licensed with Windows; loading the installed copy is fine, shipping it is not), then egui's built-in fonts.
- **If Razor is ever shared:** bundle Inter (SIL Open Font License, free to embed and ship). It's the closest open match to SF Pro's metrics, so the type scale above holds without changes.
- **Cascadia Mono** is SIL OFL. Load it from `C:\Windows\Fonts\CascadiaMono.ttf`, or bundle it; both are allowed.

## Spacing and sizes

Spacing steps: **2, 4, 6, 8, 12, 16, 24, 32** px. Nothing in between.

| Thing | Size |
|---|---|
| Gutter between panels | 2 px of `bg.app` |
| Panel padding | 8 px |
| Panel header and tab strip | 28 px tall |
| Page tabs (Media, Cut, Edit, Color, Audio, Export) | 36 px bar |
| Control heights | compact 22, default 26, large 32 |
| Button padding | 8 px sides, 4 px top and bottom |
| Item spacing (egui `item_spacing`) | 6 x 4 |
| Inspector row | 24 px |
| List and bin row | 22 px |
| Tool buttons | 28 x 28, 16 px icon centered |
| Status bar | 22 px |
| Timeline ruler | 28 px |
| Track header width | 180 px |
| Video track height | 56 default, 24 collapsed, 200 max |
| Audio track height | 48 default, 24 collapsed, 160 max |
| Clip name strip | 16 px |
| Clip trim handle hit zone | 6 px each side of an edge |
| Splitter | 2 px drawn (4 px while hovered or dragged), 6 px hit zone |
| Scrollbar | 8 px, floating; thumb `#3A3D45`, hover `#4A4E57` |

## Corner radii

| Radius | What |
|---|---|
| 0 | Panels, the timeline, monitors, meters, track lanes |
| 2 | Badges, label chips, checkbox |
| 3 | Clips, text fields, sliders, dropdowns |
| 4 | Buttons, tool buttons, panel tabs (top corners only) |
| 6 | Menus, popovers, tooltips |
| 8 | Dialogs, toasts, the Ask AI composer |

## Elevation and motion

- Panels are flat. Only things that float over the window get a shadow: menus, popovers, tooltips, dialogs, toasts. Shadow: offset 0, 4; blur 16; `#000000` at 50%. Plus a 1 px `border.default` edge.
- Hover fades 80 ms. Popovers and menus open in 120 ms. The playhead, scrubbing, trimming, panning and dragging never animate; they follow the pointer on the same frame, from the press (no drag threshold beyond 2 px).
- Timeline zoom glides: the slider, Ctrl+wheel, = and -, `\` and the Zoom tool set a target and the view eases to it (time constant 40 ms, about 90% there in 100 ms), holding the playhead or the pointer still. The slider's knob jumps straight to the target.
- The focused panel gets a 1 px `accent` outline at 55%, and its active tab a 2 px `accent` cap along the top.
- Floating panel windows get the floating shadow, a 1 px frame and 6 px corners; their tab strip is the title bar.

## Docking

Panels dock like Premiere and Resolve. The look lives in `theme::dock_style`; the behavior in the vendored egui_dock (`vendor/egui_dock/RAZOR.md`) and `shell/dock.rs`.

| Thing | Look |
|---|---|
| Tab strip | 28 px of `bg.raised`, `border.subtle` hairline along the bottom except under the active tab |
| Tab | `body` size in medium weight, 12 px padding each side, 72 px minimum, 4 px top corners, 1 px apart |
| Tab at rest | `bg.raised`, `text.secondary` |
| Tab hovered | `bg.control`, `text.primary` |
| Active tab | `bg.panel` (runs into the panel body), `text.primary` |
| Close button | 20 px slot always reserved; the X (7 px, `text.tertiary`, `text.primary` hovered on a 16 px `bg.hover` square, radius 3) shows only on the active or hovered tab |
| Overflow button | 24 px at the right of a strip whose tabs don't fit: a double chevron that opens a menu of every tab in the group |
| Splitter | `bg.app` at rest, `border.strong` hovered, `accent` while dragged |
| Smallest panel | 180 x 96; monitors 440 x 220; the timeline 420 x 150 |

While a tab is dragged:

| Thing | Look |
|---|---|
| Panel under the pointer | 1 px `accent` outline, plus 1 px guides at `accent` 22% splitting it into five zones: a center and four edge bands (30% of the shorter side, 36 to 140 px) |
| Drop area | The exact area the panel will take (half the panel for an edge, all of it for the center) filled with `accent.wash`, 2 px `accent` border |
| Drop label | A pill on the drop area (`bg.popover`, 1 px `accent` border, radius 4, `body` medium): Dock Left, Dock Right, Dock Top, Dock Bottom, Add as Tab, Float. It moves clear of the dragged tab |
| Tab strip slot | The strip filled with `accent.wash`, a ghost tab the dragged tab's width at the slot, and a 2 px `accent` marker with 4 px triangles top and bottom |
| Float | Ctrl while dragging, or dragging off the dock: a window outline (2 px `accent`, radius 8) where it will open, labelled Float |

Behavior:

- Center adds the panel as a tab; an edge splits the panel in half on that side. Dropping a tab back on its own slot does nothing. The dropped panel takes focus.
- Splitters follow the pointer and stop at each side's minimum; resizing the window never squeezes a panel below its minimum either (when the window is too small for every minimum, panels share the space in proportion to them). Double-click a splitter to return it to the page's default split.
- Middle-click a tab to close it. Right-click a tab for Close Panel, Close Other Panels in Group, Float Panel, Undock Panel Group (Dock Panel on a floating one), Maximize Panel and Reset Page Layout.
- ` (grave) maximizes the panel under the pointer to fill the page, or the focused one; ` again restores. Also in Window.
- Every page keeps its own layout, floating windows included. Layouts save when they change and come back on restart. Window > Reset Page Layout returns the current page to its default.

## Icons

`assets/icons/svg/*.svg`, one file per glyph, all drawn with `currentColor` so the app tints them. `assets/icons/atlas@1x.png` and `atlas@2x.png` hold them all in white on transparent, and `assets/icons/atlas.json` gives each one's rect in 1x pixels (double it for the 2x atlas). `assets/icons/contact-sheet.png` shows the set at 1x, 2x and a 4x blow-up.

Tools: `tool-selection`, `tool-track-select`, `tool-ripple`, `tool-roll`, `tool-rate-stretch`, `tool-razor`, `tool-slip`, `tool-slide`, `tool-hand`, `tool-zoom`, `tool-text`.

UI: `play`, `pause`, `stop`, `step-back`, `step-forward`, `go-to-in`, `go-to-out`, `loop`, `mark-in`, `mark-out`, `insert`, `overwrite`, `safe-margins`, `marker`, `marker-filled`, `lock`, `eye`, `eye-off`, `mute`, `volume`, `solo`, `target`, `sync-lock`, `keyframe`, `keyframe-empty`, `caret-left`, `caret-right`, `stopwatch`, `reset`, `add`, `remove`, `trash`, `close`, `check`, `settings`, `search`, `ai-spark`, `snap`, `link`, `record`, `import`, `fx`, `transition`, `generator`, `grip`, `disclosure-right`, `disclosure-down`.

Media bin: `folder` (a bin, drawn solid in the bin color), `folder-smart` (smart and built-in bins), `view-grid`, `view-list`, `media-video`, `media-audio`, `media-image`, `star` (Favorite), `reject` (Reject), `sort-up`, `sort-down` (the sorted column's header).

Pairs that look alike on purpose: `caret-left` / `caret-right` are the previous and next buttons (keyframes, search matches) and `disclosure-right` / `disclosure-down` are the smaller twirl-down triangles on tree rows and section headers. `reject` is the heavy X for a rating, `close` the light one for dismissing or clearing.

The app draws every icon through `crates/razor-app/src/icons.rs` (`icons::draw(painter, rect, "name", tint)`), including the panels and the menu checkmarks. Nothing paints icons out of egui shapes or font glyphs.

Cut page edits: `edit-smart-insert`, `edit-append`, `edit-ripple-overwrite`, `edit-close-up`, `edit-place-on-top`, `ripple-delete`, `source-tape`. Same language as the tools: a clip is a solid bar, the track a 1 px line, motion a solid arrowhead.

Rules for drawing new ones:

- 16 x 16 grid. Keep 1 px clear on every side unless the glyph needs the full width (arrows, the Roll tool's heads).
- Lines are 1 px, centered on half pixels (x.5) so they land on whole pixels at 1x and on whole pairs at 2x. Solid bars that must read heavy (plus, minus, the T, transport bars, in and out brackets) are 2 px on whole pixels.
- Fills are fine and often better than outlines at 16 px. Mix them: a 1 px outline plus a solid part reads better than either alone.
- Butt caps, miter joins. Round only where the object is round (lens, eye, stopwatch). 1 px corner radius on solid bars that stand for clips.
- Diagonals are allowed but keep them to 45 degrees or the steep angles of arrowheads; long shallow diagonals smear at 1x.
- The edit tools share one language: a clip is a solid bar, an edit point is a 1 px bracket, motion is a solid arrowhead. Razor is a clip split by a 2 px blade, which is the app mark's own cut.
- One color per glyph. State comes from the tint and the button background, never from a second color baked into the SVG.
- Tints: `text.secondary` at rest, `text.primary` on hover, `accent` when the tool is active or the toggle is on (snap, link, loop, solo), `meter.red` for an active mute. Toggles that are on also get `bg.active` behind them.
- Check every new icon at 1x on `bg.panel` by reading the contact sheet before committing it.

Drawing one in egui: load `atlas@2x.png` once as a texture (it stays sharp at 100% and 200% scaling; pick `atlas@1x.png` instead if the UI never scales), then draw a 16 x 16 point rect with the icon's UV and a tint:

```rust
// rect = atlas.json "icons"[name] = [x, y, w, h] in 1x pixels; the atlas is atlas_w x atlas_h in 1x pixels.
let uv = egui::Rect::from_min_size(
    egui::pos2(x / atlas_w, y / atlas_h),
    egui::vec2(16.0 / atlas_w, 16.0 / atlas_h),
);
painter.image(texture.id(), icon_rect, uv, theme::TEXT_2); // tint = Icons rules above
```

Snap `icon_rect.min` to whole physical pixels (multiply by `pixels_per_point`, round, divide back) or the 1 px lines go soft.

## egui mapping

How the tokens land in `egui::Visuals` (egui 0.38) for the shell:

| egui field | Token |
|---|---|
| `dark_mode` | `true` |
| `panel_fill` | `bg.panel` |
| `window_fill` | `bg.popover` |
| `window_stroke` | 1 px `border.default` |
| `window_corner_radius` | 8 |
| `menu_corner_radius` | 6 |
| `window_shadow`, `popup_shadow` | offset [0, 4], blur 16, spread 0, `#000000` at 50% |
| `extreme_bg_color` | `bg.app` (text field and scroll backgrounds) |
| `text_edit_bg_color` | `bg.control` |
| `faint_bg_color` | `bg.raised` (striped rows) |
| `code_bg_color` | `bg.raised` |
| `selection.bg_fill` | `accent` at 35% |
| `selection.stroke` | 1 px `accent` |
| `hyperlink_color` | `accent` |
| `warn_fg_color` | `status.warning` |
| `error_fg_color` | `#FF6B64` |
| `widgets.noninteractive` | bg `bg.panel`, stroke 1 px `border.subtle`, fg `text.secondary` |
| `widgets.inactive` | bg and weak bg `bg.control`, no stroke, fg `text.primary`, radius 4 |
| `widgets.hovered` | bg and weak bg `bg.hover`, stroke 1 px `border.strong`, fg `text.primary` |
| `widgets.active` | bg and weak bg `bg.active`, stroke 1 px `accent`, fg `text.primary` |
| `widgets.open` | bg and weak bg `bg.active`, stroke 1 px `border.default`, fg `text.primary` |
| `spacing.item_spacing` | 6 x 4 |
| `spacing.button_padding` | 8 x 4 |
| `spacing.interact_size.y` | 26 |

Primary buttons (Export, Send in Ask AI) are drawn by hand: fill `accent`, label `text.on-accent` in `strong`, radius 4.

Constants, ready to paste into the shell's theme module:

```rust
use egui::Color32;

pub const BG_APP: Color32 = Color32::from_rgb(0x0E, 0x0F, 0x12);
pub const BG_PANEL: Color32 = Color32::from_rgb(0x16, 0x17, 0x1B);
pub const BG_RAISED: Color32 = Color32::from_rgb(0x1D, 0x1F, 0x24);
pub const BG_CONTROL: Color32 = Color32::from_rgb(0x25, 0x27, 0x2D);
pub const BG_HOVER: Color32 = Color32::from_rgb(0x2D, 0x30, 0x37);
pub const BG_ACTIVE: Color32 = Color32::from_rgb(0x36, 0x3A, 0x42);
pub const BG_POPOVER: Color32 = Color32::from_rgb(0x20, 0x22, 0x27);
pub const BG_VIEWER: Color32 = Color32::from_rgb(0x0A, 0x0B, 0x0D);
pub const LANE: Color32 = Color32::from_rgb(0x13, 0x14, 0x18);
pub const LANE_TARGET: Color32 = Color32::from_rgb(0x17, 0x19, 0x20);

pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x24, 0x26, 0x2C);
pub const BORDER: Color32 = Color32::from_rgb(0x31, 0x34, 0x3B);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x45, 0x49, 0x52);

pub const TEXT: Color32 = Color32::from_rgb(0xE8, 0xE9, 0xEC);
pub const TEXT_2: Color32 = Color32::from_rgb(0xA9, 0xAD, 0xB7);
pub const TEXT_3: Color32 = Color32::from_rgb(0x73, 0x78, 0x84);
pub const TEXT_OFF: Color32 = Color32::from_rgb(0x4C, 0x50, 0x59);
pub const TEXT_ON_ACCENT: Color32 = Color32::from_rgb(0x1A, 0x12, 0x06);
pub const TEXT_ON_CLIP: Color32 = Color32::from_rgb(0xF4, 0xF5, 0xF7);

pub const ACCENT: Color32 = Color32::from_rgb(0xF2, 0xA9, 0x3B);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xF7, 0xBA, 0x5C);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0xD9, 0x92, 0x2A);
pub const ACCENT_MUTED: Color32 = Color32::from_rgb(0x39, 0x2E, 0x20);
pub const AI: Color32 = Color32::from_rgb(0x8F, 0xB4, 0xFF);
pub const SNAP: Color32 = Color32::from_rgb(0x7C, 0xD8, 0xFF);

// (body, name strip)
pub const CLIP_VIDEO: (Color32, Color32) = (Color32::from_rgb(0x3D, 0x6F, 0xA8), Color32::from_rgb(0x4E, 0x82, 0xBD));
pub const CLIP_AUDIO: (Color32, Color32) = (Color32::from_rgb(0x28, 0x7A, 0x5B), Color32::from_rgb(0x33, 0x90, 0x6C));
pub const CLIP_TITLE: (Color32, Color32) = (Color32::from_rgb(0x91, 0x52, 0xB0), Color32::from_rgb(0xA5, 0x66, 0xC4));
pub const CLIP_ADJUSTMENT: (Color32, Color32) = (Color32::from_rgb(0x67, 0x6C, 0x7A), Color32::from_rgb(0x7A, 0x7F, 0x8E));
pub const CLIP_NESTED: (Color32, Color32) = (Color32::from_rgb(0xAE, 0x4F, 0x6E), Color32::from_rgb(0xC2, 0x63, 0x83));
pub const CLIP_GENERATOR: (Color32, Color32) = (Color32::from_rgb(0x75, 0x69, 0x5A), Color32::from_rgb(0x87, 0x7B, 0x6B));
pub const CLIP_CAPTION: (Color32, Color32) = (Color32::from_rgb(0x2F, 0x76, 0x82), Color32::from_rgb(0x3A, 0x8A, 0x97));
pub const CLIP_OFFLINE: (Color32, Color32) = (Color32::from_rgb(0x5A, 0x1F, 0x22), Color32::from_rgb(0x7A, 0x2A, 0x2E));
pub const WAVEFORM: Color32 = Color32::from_rgb(0x8E, 0xDD, 0xBB);

// razor_core::Label -> (swatch, clip body). None uses the clip type color.
pub fn label_colors(label: razor_core::Label) -> Option<(Color32, Color32)> {
    use razor_core::Label::*;
    let (s, c) = match label {
        None => return Option::None,
        Red => (0xF0524A, 0xC0443F),
        Orange => (0xF5893A, 0xAD5A1C),
        Yellow => (0xF2D43D, 0x85700F),
        Green => (0x5CCB5F, 0x3D7D3A),
        Cyan => (0x3FC9DB, 0x2A7A87),
        Blue => (0x5B8DEF, 0x3D66B8),
        Purple => (0xA879F0, 0x7A4FB8),
        Pink => (0xF06BB4, 0xB04A85),
        Gray => (0x9AA0AB, 0x5F646F),
    };
    let rgb = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    Some((rgb(s), rgb(c)))
}

pub const METER_GREEN: Color32 = Color32::from_rgb(0x3C, 0xCB, 0x6E);
pub const METER_YELLOW: Color32 = Color32::from_rgb(0xE8, 0xD1, 0x3A);
pub const METER_RED: Color32 = Color32::from_rgb(0xF0, 0x45, 0x3F);
pub const METER_OFF: Color32 = Color32::from_rgb(0x1F, 0x21, 0x25);
```

## Windows integration

- `crates/razor-app/build.rs` embeds `assets/app/razor.ico` as icon group 1 and `assets/app/razor-project.ico` as group 2, plus version info (ProductName and FileDescription "Razor", so Task Manager says Razor and not razor-app). Uses the `winresource` build-dependency; on the GNU toolchain it runs WinLibs' `windres`, which `env.sh` puts on PATH.
- The window icon (title bar, Alt+Tab while running) is separate from the exe icon: the shell sets it with `egui::ViewportBuilder::with_icon`, decoding `assets/app/razor-256.png` (embedding a PNG with `include_bytes!` is fine; it's our own art).
- `packaging/build-release.sh` builds release `Razor.exe` and makes the portable folder `F:\Space\Razor\Release\Razor`: the exe, only the DLLs it imports (walked from the import tables), and the install scripts.
- `packaging/install.ps1` installs per user with no admin to `F:\Space\Razor\App`: Start menu shortcut, `.razorproj` association with the project icon (`Razor.exe,-2`), App Paths (Win+R `razor`), and an Apps & features entry. It records everything it made in `install.json`; `packaging/uninstall.ps1` removes exactly that.
- Project files use `.razorproj`. `.razor` is Blazor's component extension (and PowerToys has a preview handler for it on Baron's PC), and `.rzr` was the old Speed Razor editor's project file, so both were avoided. The installer only sets its own values and the uninstaller only removes those. If the extension ever changes, change `razor_core::PROJECT_EXT` and `$Ext` in `install.ps1` together.
- The DLL walk only sees DLLs in the import tables. Anything loaded at runtime with `LoadLibrary` (for example `dxcompiler.dll` if wgpu is ever switched to the DXC shader compiler) has to be added to `build-release.sh` by hand.
