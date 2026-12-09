# Razor Templates - Format

A template is a ready-made graphic (a lower third, a score bug, an end card) saved as one JSON file in `assets/templates/`. Dropping one on the timeline makes a group of clips, one per layer, that moves as one. Its fields (names, colors, fonts, a logo) stay editable afterwards from the inspector or through Ask AI, and the graphic lays itself out again when a field changes or the canvas changes shape.

- Code: `razor_core::template` (format and layout), `razor-core/src/ops/templates.rs` (timeline ops), `crates/razor-templates` (the library, the font measurer, the thumbnail tool).
- Thumbnails: `assets/templates/previews/<id>.png`, made with `template-previews` (below).
- Every file is checked by `cargo test -p razor-templates`: it parses, lays out on all four canvases with real fonts, keeps its text in the frame, passes `Project::validate`, and its fields round-trip.

## Units

Lengths are **design units**: pixels when the frame's short side is 1080. A 1080x1920 reel is 1080 x 1920 units, a 1920x1080 video is 1920 x 1080, a square is 1080 x 1080 and 4:5 is 1080 x 1350. Font sizes, strokes, shadows and padding use the same unit (`TextStyle` does too), so one design holds on every canvas.

A length is a number (`24`), a percentage of the reference box (`"50%"`), or both (`"100%+48"`, `"100%-12"`). Times are seconds from the start (`0.4`) or from the end (`"end"`, `"end-0.5"`).

## The file

```json
{
  "id": "lower-third-jcut",
  "name": "Lower Third: J-Cut",
  "category": "lower_third",
  "description": "What it is and when to use it. Claude reads this.",
  "tags": ["name", "interview"],
  "best_for": ["16:9", "9:16"],
  "duration": 5,
  "min_duration": 2,
  "preview_at": 2.5,
  "fields": [ ... ],
  "layers": [ ... ]
}
```

| Key | Meaning |
|---|---|
| `id` | Stable id, lowercase with hyphens. Must match the file name. Project files store it. |
| `name` | Shown in the browser. |
| `category` | Shelf: `lower_third`, `title`, `social`, `callout`, `caption`, `sports`, `app`, `end_card`, `credits`, `mustangs`. |
| `description` | One or two sentences. Claude picks templates by it. |
| `best_for` | Canvases the design was made for first; the first one is the thumbnail. All four always work. |
| `duration` | Default length in seconds. |
| `min_duration` | Shortest length that still plays the animations (default: half of `duration`). |
| `preview_at` | Thumbnail time (default: 60% of `duration`). |

## Fields

```json
{"id": "name", "label": "Name", "type": "text", "default": "Baron Gartner", "help": "...", "multiline": false}
```

| `type` | Value |
|---|---|
| `text` | Any text. `multiline` allows line breaks. |
| `color` | `#rrggbb` or `#rrggbbaa`, optionally `@0.6` to scale the alpha. |
| `font` | A font family name. |
| `image` | Path to a PNG or JPEG (a logo). Its layers show once the file is in the bin (`razor_templates::add` imports it). |

Layer strings use fields as `{id}`: `"text": "#{number} {scorer}"`, `"fill": "{accent}"`, `"color": "{accent}@0.4"`, `"font": "{font}"`. Unknown names stay as written.

Every template also takes two reserved instance fields:

- `_scale`: percent. Sizes everything (fonts, offsets, sizes in units) around its anchors. Default 100.
- `_offset`: `"dx,dy"` in units. Moves everything placed in the safe area. This is how a graphic is moved by hand (dragging it on the viewer should write this field), so a later field edit keeps it where it was put.

## Layers

Bottom first, like tracks. Layers that overlap in time each get their own video track; layers that follow each other share one.

| Key | Meaning |
|---|---|
| `id` | Unique in the template. Other layers refer to it. |
| `type` | `title`, `shape`, `generator`, `adjustment`, `image`. |
| `name` | Clip name on the timeline (default: template name and layer id). |
| `in`, `out` | When the layer starts and ends (default `0` and `"end"`). |
| `when`, `unless` | Only when the named field is filled in, or empty. |
| `layout`, `aspect` | Where it sits (below). |
| `rotate` | Static rotation in degrees, clockwise. |
| `pivot` | Point it scales and rotates about, fractions of its own box (default: its `origin`). |
| `opacity` | Percent (default 100). |
| `blend` | A blend mode from `razor.opacity` (`screen`, `multiply`, ...). |
| `effects` | `[{"kind": "razor.blur.gaussian", "params": {"radius": 30}}]`, registry effects with param values. |
| `enter`, `exit` | Motion presets (below). |
| `keys` | Hand keyframes (below). |

### Titles

```json
{
  "id": "name", "type": "title", "text": "{name}",
  "style": {"font": "SF Pro Display", "size": 54, "weight": 700, "color": "{ink}", "tracking": -6,
            "stroke": {"color": "#000000", "width": 6}, "shadow": {"color": "#000000@0.6", "offset": [0, 4], "blur": 12},
            "background": {"color": "#FFFFFF", "pad": 16}, "line_height": 1.1, "align": "left", "uppercase": true},
  "shrink": {"max_lines": 2, "min_size": 40},
  "text_in": "typewriter", "text_out": "fade", "text_anim_dur": 0.4,
  "roll": false
}
```

- `style` is `razor_core::TextStyle` with field strings allowed. `tracking` is in thousandths of an em. A title whose text comes out blank is left out, and so is every layer placed relative to it.
- `shrink` lowers the size (down to `min_size`) until the text fits `max_lines` lines and the wrap width.
- `text_in`, `text_out`: the title animations every title has (`fade`, `slide_up`, `pop`, `typewriter`, `word_by_word`, ...).
- `roll`: credits. The title travels from below the frame to above it over its length.
- A title is placed by its **cap box**: from the cap height of its first line to the baseline of its last, across its glyphs. That's how type is aligned in design tools, and it's what `rel` measures from. With a `background` the box the eye sees is the background box, so that's used instead.

### Shapes

```json
{"id": "plate", "type": "shape", "shape": {"kind": "rect", "radius": 8, "fill": "{accent}", "stroke": {"color": "#FFFFFF@0.3", "width": 1.5}}}
```

`kind` is `rect`, `ellipse` or `line`. A line runs from its box's top left by its size (sizes may be negative for other directions); without a stroke it's 4 units of the fill color.

### Generators, adjustment layers, images

- `generator`: `"generator": "razor.gen.solid"` (the default) with `"color": "{ground}"` or `"params": {...}`. Fills the frame, or the box its layout gives it.
- `adjustment`: its `effects` apply to everything under it. With a layout size it only covers that box (a frosted panel). Move adjustment layers with crops and opacity only: offsets and scale move the processed picture itself.
- `image`: `"image": "{logo}"`, contained in its box, pushed toward the box's origin side.

## Layout

```json
"layout": {"area": "safe", "anchor": "bottom_left", "at": [28, -90], "origin": [0, 1], "size": [40, "100%"], "max_width": "80%"},
"aspect": {"9:16": {"font_size": 58}, "16:9": {"hidden": true}}
```

How a layer finds its place:

1. **Reference box.** `area: "safe"` (default) is the canvas inside its safe margins; `area: "frame"` is the whole frame. `rel: "name"` uses another layer's box instead, and `rel: "name,role"` the box around several, so a plate can hug two lines of text.
2. **Anchor.** One of `top_left`, `top`, `top_right`, `left`, `center` (default), `right`, `bottom_left`, `bottom`, `bottom_right` on the reference box.
3. **at.** Offset from the anchor, right and down. Percentages are of the reference box.
4. **origin.** The point of this layer's own box that lands there, as fractions (default: the anchor's, so `bottom_left` puts the layer's bottom left corner on the safe area's bottom left corner).
5. **size.** The box for shapes, images and boxed generators. Percentages are of the reference box: `["100%+48", "100%+32"]` on a `rel` title is a plate 24 units wider than the text on each side.

Titles also take `font_size` (overrides `style.size`), `max_width` (wrap width; default and percentages: the width of their area) and `align`. Shapes take `radius`. Any layer takes `hidden` and `pivot` (overrides the layer's `pivot` on that canvas).

**Big rotated shapes.** The compositor clips an item to the frame before it moves, scales and rotates it, so a rotated slab or band whose box runs past the frame edge shows a cut corner. Keep the box inside the frame and grow it past the edges with a static scale key about the pivot: `"pivot": [1, 0.5], "rotate": 9, "keys": {"scale": [[0, 165]]}` (the player card's slab, the Final wedge, the Game Day band).

`aspect` overrides any of these per canvas (`"16:9"`, `"9:16"`, `"1:1"`, `"4:5"`), key by key. Frames of other shapes use the nearest canvas.

Safe margins (left, top, right, bottom), in units:

| Canvas | Margins | Why |
|---|---|---|
| 16:9 | 96, 64, 96, 64 | Action safe |
| 9:16 | 64, 220, 140, 440 | Reels and TikTok: the header, the buttons on the right, the caption and handle at the bottom |
| 1:1 | 64, 64, 64, 64 | |
| 4:5 | 64, 72, 64, 96 | Feed posts |

## Motion

`enter` and `exit` take a preset name or a full spec:

```json
"enter": "wipe_right",
"exit": {"preset": "slide_down", "dur": 0.35, "delay": 0.1, "dist": 60, "ease": "in_cubic"}
```

| Preset | Enter | Exit |
|---|---|---|
| `fade` | Opacity from 0 | Opacity to 0 |
| `wipe_right`, `wipe_left`, `wipe_up`, `wipe_down` | Revealed in that direction (a crop of its own box) | Hidden continuing that direction |
| `grow`, `grow_x`, `grow_y` | Scales from 0 about the pivot | Scales to 0 |
| `pop` | Scale 55% with overshoot, fading in | Scale to 80%, fading out |
| `punch` | Scale down from 135%, fading in | Scale up to 112%, fading out |
| `slide_up`, `slide_down`, `slide_left`, `slide_right` | Moves `dist` units (default 48) in that direction into place, fading in | Moves away in that direction |
| `rise` | A short slide up (28 units) | A short slide up and out |

Enter starts `delay` seconds after the layer does; exit finishes `delay` seconds before it ends. Default lengths: 0.55 s in (0.4 for `pop` and `punch`), 0.35 s out. Default eases: `out_expo` in (`out_back` for `pop`), `in_cubic` out.

`keys` are hand keyframes and replace what the presets make for the same param:

```json
"keys": {
  "opacity": [[0, 0], [0.3, 100, "out_cubic"], ["end-0.2", 100], ["end", 0]],
  "offset": [[0, [-90, 0], "out_expo"], [0.8, [0, 0]]],
  "crop_bottom": [[0, 50]]
}
```

Each key is `[time, value]` or `[time, value, "ease"]`, time within the layer, the ease shaping the move to the next key. Params:

| Param | Value |
|---|---|
| `opacity` | Percent of the layer's `opacity` |
| `offset` | `[dx, dy]` in units from where the layout put it |
| `scale`, `scale_x`, `scale_y` | Percent |
| `rotation` | Degrees added to `rotate` |
| `crop_left`, `crop_top`, `crop_right`, `crop_bottom` | Percent of the layer's own box. 0 and 100 sit just outside its strokes and shadows; values between are on the box the eye sees, so `crop_bottom: 50` cuts a title through the middle of its capitals. |

Eases: `linear`, `hold`, `ease_in`, `ease_out`, `ease_in_out`, `in_cubic`, `out_cubic`, `in_out_cubic`, `in_quart`, `out_quart`, `in_expo`, `out_expo`, `in_out_expo`, `out_back`, `in_back`.

## On the timeline

- `Project::add_template(seq, &template, at, duration, &fields, base_track, &measure)` puts an instance on the video tracks just above whatever is there at that time (or from `base_track` up), adding tracks as needed, and groups its clips. The definition is copied into `Project::templates`.
- Every clip of an instance carries a `template` param on its transform: the template id, its layer and the instance's field values. Split pieces stay part of the instance; pasted copies get their own group, so they're their own instance.
- `Project::update_template(seq, item, &changes, &measure)` changes fields and lays the instance out again: a longer name grows its plate, a blank subtitle removes its layer, a logo set later adds one.
- `Project::relayout_templates(seq, &measure)` lays every instance out again after `set_canvas`, or in a copy of a sequence made for another shape.
- The template owns its clips' content, layout and animation; an update rewrites them. Move or size an instance with `_offset` and `_scale`, and trim or move it on the timeline like any group.
- `razor_templates::add`, `update` and `relayout` do the same with the shared font measurer and import image fields first. `razor_templates::catalog()` is the library as JSON for the Ask AI tools.

## Fonts

| Font | Where it comes from |
|---|---|
| SF Pro Display, Text, Rounded | `F:\Space\SF Pro Fonts`, loaded at runtime on Baron's PC only. Apple's license forbids bundling it. |
| Anton, Barlow Condensed | `assets/fonts`, SIL Open Font License, bundled. The McKnight Mustangs templates use them, as the team's posts do. |

Barlow Condensed's weights are separate families in these files: `Barlow Condensed` (Bold, 700), `Barlow Condensed Medium` (500), `Barlow Condensed SemiBold` (600) and `Barlow Condensed ExtraBold` (800). Name the family with the weight in it.

Fallbacks: a family that isn't installed falls back to the system sans (Segoe UI on Windows). If Razor is ever shared, bundle Inter (SIL OFL) and use it where these templates say SF Pro; its metrics are close enough that the layouts hold.

## Thumbnails

```bash
export CARGO_TARGET_DIR='F:\Space\Razor\Build\templates'
bash /f/Space/Razor/Toolchain/lowcargo.sh run -p razor-templates --features preview --bin template-previews -- --qa 'F:\Space\Razor\Build\templates\qa'
```

Writes `assets/templates/previews/<id>.png` at the first `best_for` canvas (540 on the short side) over stand-in footage, and with `--qa`, a sheet per template showing all four canvases plus `All.png`, and warnings for text outside the frame or the safe area. `--only id,id` renders some; `--stress` doubles every text field to check long names. The thumbnails come from a small CPU rasterizer in `razor-templates` that follows the compositor's rules; the real look is whatever `razor-render` draws.
