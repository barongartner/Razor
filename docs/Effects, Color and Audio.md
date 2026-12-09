# Effects, Color and Audio

Every effect, transition, generator, color tool and audio effect in Razor, with every setting and its default.

## How this page is made

The tables below come straight from the effect registry in `razor-core`. That's the same list the inspector builds its controls from and the same list Claude reads when you use Ask AI, so this page can't describe an effect that doesn't exist or miss one that does.

Don't edit the tables by hand. When the registry changes, run:

```bash
cargo run -p razor-docs-gen
```

The `razor-docs-gen` tests fail if you forget, so the page stays in sync.

## Reading the tables

- **Id** is what the project file stores and what Claude uses. It never changes once it ships.
- **Default** is the value a fresh effect starts with. Percentages are shown as 0 to 100.
- **Range** is what the control accepts. Where it says "(slider)" and "typed", the slider covers the useful range and you can type a bigger value.
- **Position** values are in frame units: 0, 0 is the top left, 1, 1 is the bottom right, and 0.5, 0.5 is the middle.
- **Keyframes: yes** means you can animate it. Choices, toggles and files can't be keyframed.
- **Helper pass** means the effect needs analysis on the render helper before it can draw. Stabilize is the one that does today. Until the analysis lands, the clip plays without the effect. See `The Render Helper.md`.

## Where things live

- **Built into every clip:** Transform, Opacity, Volume and Pan are on every item already. You never add them. They're at the top of the inspector.
- **Video effects and color tools** stack on a clip in order, top to bottom. Drag to reorder. Put them on an adjustment layer to hit every track below it at once.
- **Transitions** sit on a cut between two clips, or on the start or end of one clip.
- **Generators** are clips of their own. They don't need any media.
- **Audio effects** stack on a clip, a track or the master bus.

Two names appear twice on purpose. The built-in **Transform** (`razor.transform`) moves the clip itself. The **Transform** effect (`razor.distort.transform`) does the same thing as a stackable effect, which is what you want on an adjustment layer for a zoom or a shake across several clips.

## Things that aren't in the registry

These are part of Razor but aren't effects, so they don't appear in the tables:

- **Text, titles, shapes and captions** are their own clip types with their own inspector. See `Editing.md`.
- **Auto ducking** isn't an effect you add. You pick the music track and the voice track, and Razor writes volume keyframes on the music. You can then move or delete those keyframes like any others. The defaults: the music drops 12 dB, takes 250 ms to go down, 600 ms to come back up, and stays down through pauses shorter than 1.2 seconds so it doesn't bob. With no transcript, Razor finds the talking by listening for activity on the voice track. See `Ask AI.md` for "duck the music".
- **Speed, reverse and freeze frames** are clip properties, not effects. See `Editing.md`.
- **Scopes** (waveform, vectorscope, RGB parade, histogram) and the before and after split view are viewers on the Color page, not effects. They never change your picture.
- **Loudness normalize** measures the clip or the mix and sets its gain to hit a target, -14 LUFS for social by default, without pushing the true peak over the ceiling.

## The list

<!-- BEGIN GENERATED: razor-docs-gen. Do not edit by hand. -->

### Everything at a glance

69 entries in the registry.

| Name | Id | Section | Helper pass |
|---|---|---|---|
| Transform | `razor.transform` | Built into every clip |  |
| Opacity | `razor.opacity` | Built into every clip |  |
| Volume | `razor.volume` | Built into every clip |  |
| Pan | `razor.pan` | Built into every clip |  |
| Gaussian Blur | `razor.blur.gaussian` | Video effects |  |
| Fast Box Blur | `razor.blur.box` | Video effects |  |
| Directional Blur | `razor.blur.directional` | Video effects |  |
| Radial Blur | `razor.blur.radial` | Video effects |  |
| Sharpen | `razor.sharpen.sharpen` | Video effects |  |
| Unsharp Mask | `razor.sharpen.unsharp_mask` | Video effects |  |
| Glow | `razor.stylize.glow` | Video effects |  |
| Drop Shadow | `razor.stylize.drop_shadow` | Video effects |  |
| Film Grain | `razor.stylize.grain` | Video effects |  |
| Mosaic | `razor.stylize.mosaic` | Video effects |  |
| Posterize | `razor.stylize.posterize` | Video effects |  |
| Invert | `razor.stylize.invert` | Video effects |  |
| Transform | `razor.distort.transform` | Video effects |  |
| Mirror | `razor.distort.mirror` | Video effects |  |
| Lens Distortion | `razor.distort.lens` | Video effects |  |
| Chroma Key | `razor.key.chroma` | Video effects |  |
| Luma Key | `razor.key.luma` | Video effects |  |
| Stabilize | `razor.distort.stabilize` | Video effects | yes |
| Basic Correction | `razor.color.basic` | Color tools |  |
| Color Wheels | `razor.color.wheels` | Color tools |  |
| RGB Curves | `razor.color.curves` | Color tools |  |
| Hue Curves | `razor.color.hue_curves` | Color tools |  |
| LUT | `razor.color.lut` | Color tools |  |
| Creative | `razor.color.creative` | Color tools |  |
| HSL Qualifier | `razor.color.qualifier` | Color tools |  |
| Vignette | `razor.color.vignette` | Color tools |  |
| Black & White | `razor.color.bw` | Color tools |  |
| Tint | `razor.color.tint` | Color tools |  |
| Match Color | `razor.color.match` | Color tools |  |
| Auto Color | `razor.color.auto` | Color tools |  |
| Cross Dissolve | `razor.transition.cross_dissolve` | Video transitions |  |
| Dip to Black | `razor.transition.dip_to_black` | Video transitions |  |
| Dip to White | `razor.transition.dip_to_white` | Video transitions |  |
| Additive Dissolve | `razor.transition.additive_dissolve` | Video transitions |  |
| Film Dissolve | `razor.transition.film_dissolve` | Video transitions |  |
| Wipe | `razor.transition.wipe` | Video transitions |  |
| Clock Wipe | `razor.transition.clock_wipe` | Video transitions |  |
| Iris Round | `razor.transition.iris_round` | Video transitions |  |
| Iris Box | `razor.transition.iris_box` | Video transitions |  |
| Push | `razor.transition.push` | Video transitions |  |
| Slide | `razor.transition.slide` | Video transitions |  |
| Zoom | `razor.transition.zoom` | Video transitions |  |
| Whip | `razor.transition.whip` | Video transitions |  |
| Luma Fade | `razor.transition.luma_fade` | Video transitions |  |
| Constant Power | `razor.transition.audio_crossfade` | Audio transitions |  |
| Constant Gain | `razor.transition.audio_constant_gain` | Audio transitions |  |
| Exponential Fade | `razor.transition.audio_exponential` | Audio transitions |  |
| Color Matte | `razor.gen.solid` | Generators |  |
| Linear Gradient | `razor.gen.linear_gradient` | Generators |  |
| Radial Gradient | `razor.gen.radial_gradient` | Generators |  |
| Bars | `razor.gen.bars` | Generators |  |
| Noise | `razor.gen.noise` | Generators |  |
| Checkerboard | `razor.gen.checkerboard` | Generators |  |
| Countdown Leader | `razor.gen.countdown` | Generators |  |
| Gain | `razor.audio.gain` | Audio effects |  |
| Parametric EQ | `razor.audio.eq` | Audio effects |  |
| Compressor | `razor.audio.compressor` | Audio effects |  |
| Limiter | `razor.audio.limiter` | Audio effects |  |
| Noise Gate | `razor.audio.gate` | Audio effects |  |
| Noise Removal | `razor.audio.denoise` | Audio effects |  |
| De-Esser | `razor.audio.deesser` | Audio effects |  |
| Hum Removal | `razor.audio.hum` | Audio effects |  |
| Reverb | `razor.audio.reverb` | Audio effects |  |
| Delay | `razor.audio.delay` | Audio effects |  |
| Bass and Treble | `razor.audio.tone` | Audio effects |  |

### Built into every clip

#### Transform

`razor.transform`, Built in

Position, scale, rotation, crop and flip of the item. `fit` decides how media of a different shape fills the frame: fit letterboxes, fill crops to cover (use fill to turn wide footage into a vertical reel).

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Fit | fit | fit, fill, stretch, none | no | How the media is sized to the frame before scale applies. |
| Position | 0.5, 0.5 | x, y in frame units | yes | Center of the item in normalized frame coordinates; 0.5, 0.5 is the middle. |
| Scale | 100 | 0 to 400 % (slider), 0 to 10000 typed | yes |  |
| Scale Width | 100 | 0 to 400 % (slider), 0 to 10000 typed | yes |  |
| Scale Height | 100 | 0 to 400 % (slider), 0 to 10000 typed | yes |  |
| Rotation | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes |  |
| Anchor Point | 0.5, 0.5 | -10 to 10 | yes | Pivot inside the item, normalized; 0.5, 0.5 is its center. |
| Crop Left | 0 | 0 to 100 % | yes |  |
| Crop Top | 0 | 0 to 100 % | yes |  |
| Crop Right | 0 | 0 to 100 % | yes |  |
| Crop Bottom | 0 | 0 to 100 % | yes |  |
| Flip Horizontal | off | on, off | no |  |
| Flip Vertical | off | on, off | no |  |

#### Opacity

`razor.opacity`, Built in

How see-through the item is and how it blends with the tracks below.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Opacity | 100 | 0 to 100 % | yes |  |
| Blend Mode | normal | normal, add, multiply, screen, overlay, soft_light, hard_light, darken, lighten, difference, color_dodge, color_burn | no |  |

#### Volume

`razor.volume`, Built in

Clip loudness in dB. Keyframe it to duck or fade.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Level | 0 | -40 to 15 dB (slider), -96 to 15 typed | yes |  |

#### Pan

`razor.pan`, Built in

Left/right balance, -100 is hard left.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Pan | 0 | -100 to 100 | yes |  |

### Video effects

#### Gaussian Blur

`razor.blur.gaussian`, Blur

Smooth, even blur done in linear light, fast at any radius. Use it for a blurred background behind vertical footage, to defocus, or to hide something with a mask.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Blurriness | 10 | 0 to 100 px (slider), 0 to 500 typed | yes | How far the blur spreads, in pixels at full resolution. |
| Direction | both | both, horizontal, vertical | no | Blur both ways, or only left-right or up-down. |
| Repeat Edge Pixels | on | on, off | no | On: edges stay solid. Off: the picture fades out at the frame edge. |

#### Fast Box Blur

`razor.blur.box`, Blur

Box-shaped blur. One iteration gives square, hard-edged bokeh; three or more look like a Gaussian. Use Gaussian Blur unless you want that boxy look.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Blur Radius | 10 | 0 to 100 px (slider), 0 to 500 typed | yes | Half-width of the box, in pixels. |
| Iterations | 3 | 1 to 5 | no | How many times the box runs; more is smoother. |
| Direction | both | both, horizontal, vertical | no |  |
| Repeat Edge Pixels | on | on, off | no |  |

#### Directional Blur

`razor.blur.directional`, Blur

Motion-blur streaks along one direction, centered on each pixel. Use it to fake speed on a moving title or a fast pan.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Streak direction; 0 is horizontal, 90 is vertical. |
| Blur Length | 30 | 0 to 300 px (slider), 0 to 2000 typed | yes | Total streak length in pixels. |

#### Radial Blur

`razor.blur.radial`, Blur

Zoom blur (streaks toward a center, like a fast push-in) or spin blur (circular smear around the center). Good for impact frames and energetic intros.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Type | zoom | zoom, spin | no |  |
| Amount | 20 | 0 to 100 (slider), 0 to 360 typed | yes | Zoom: percent of the distance to the center the streaks reach (20 is strong). Spin: degrees of rotation smear. |
| Center | 0.5, 0.5 | x, y in frame units | yes |  |

#### Sharpen

`razor.sharpen.sharpen`, Sharpen

Quick one-pixel sharpen. Use a little (20 to 60) on soft phone footage; too much gives halos and grain.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Sharpen Amount | 50 | 0 to 200 % (slider), 0 to 500 typed | yes |  |

#### Unsharp Mask

`razor.sharpen.unsharp_mask`, Sharpen

Controlled sharpening: boosts edges wider than the radius, and the threshold leaves flat areas (skin, sky) alone. Better than Sharpen for faces.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 80 | 0 to 300 % (slider), 0 to 500 typed | yes |  |
| Radius | 2 | 0 to 20 px (slider), 0 to 100 typed | yes | Width of the edges that get sharpened, in pixels. |
| Threshold | 0 | 0 to 20 % (slider), 0 to 100 typed | yes | Contrast below this is left alone, so noise doesn't get sharpened. |

#### Glow

`razor.stylize.glow`, Stylize

Bright parts bleed soft light around them, in linear light like a real lens. Good on neon, lights, titles and dreamy looks.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Threshold | 60 | 0 to 100 % | yes | Only areas brighter than this glow. |
| Radius | 40 | 0 to 200 px (slider), 0 to 1000 typed | yes | How far the glow spreads, in pixels. |
| Intensity | 100 | 0 to 400 % (slider), 0 to 1000 typed | yes |  |
| Tint | #ffffff | color | yes | Multiplies the glow; white keeps the original colors. |

#### Drop Shadow

`razor.stylize.drop_shadow`, Stylize

Soft shadow behind the item's shape (uses its transparency), so titles, cutouts and logos lift off the background.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Shadow Color | #000000 | color | yes |  |
| Opacity | 50 | 0 to 100 % | yes |  |
| Direction | 135 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Where the shadow falls: 0 is up, 90 right, 135 down-right, 180 down. |
| Distance | 12 | 0 to 100 px (slider), 0 to 2000 typed | yes |  |
| Softness | 15 | 0 to 100 px (slider), 0 to 1000 typed | yes |  |
| Shadow Only | off | on, off | no |  |

#### Film Grain

`razor.stylize.grain`, Stylize

Animated film grain, strongest in the midtones. Adds texture to flat digital footage and hides banding; 10 to 30 is subtle.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 25 | 0 to 100 % | yes |  |
| Grain Size | 1.5 | 0.5 to 6 px (slider), 0.1 to 20 typed | yes |  |
| Color | 0 | 0 to 100 % | yes | 0 is monochrome grain, 100 is fully colored noise. |
| Animate | on | on, off | no | New grain every frame; off freezes it. |
| Seed | 0 | 0 to 100000 | no |  |

#### Mosaic

`razor.stylize.mosaic`, Stylize

Pixelates into square blocks. Use with a mask to censor faces, plates or screens.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Block Size | 40 | 0 to 200 px (slider), 0 to 2000 typed | yes |  |
| Sharp Colors | on | on, off | no | On: each block takes the color at its center. Off: the block's average. |

#### Posterize

`razor.stylize.posterize`, Stylize

Cuts each color channel down to a few levels for a flat, poster-print look.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Levels | 6 | 2 to 16 (slider), 2 to 64 typed | yes |  |

#### Invert

`razor.stylize.invert`, Stylize

Negative image: inverts the colors, one channel, brightness only (luma keeps the hues) or the alpha.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Channel | rgb | rgb, red, green, blue, luma, alpha | no |  |
| Blend With Original | 100 | 0 to 100 % | yes | 100 is fully inverted. |

#### Transform

`razor.distort.transform`, Distort

The same position, scale, rotation, crop and flip as an item's built-in Transform, as a stackable effect. Put it on an adjustment layer to move, zoom or shake everything below at once.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Fit | fit | fit, fill, stretch, none | no | Kept for parity with the built-in Transform; the input is already frame-sized here, so it changes nothing. |
| Position | 0.5, 0.5 | x, y in frame units | yes | Where the anchor lands, normalized; 0.5, 0.5 is the middle. |
| Scale | 100 | 0 to 400 % (slider), 0 to 10000 typed | yes |  |
| Scale Width | 100 | 0 to 400 % (slider), 0 to 10000 typed | yes |  |
| Scale Height | 100 | 0 to 400 % (slider), 0 to 10000 typed | yes |  |
| Rotation | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Clockwise degrees. |
| Anchor Point | 0.5, 0.5 | -10 to 10 | yes | Pivot inside the picture, normalized; 0.5, 0.5 is its center. |
| Crop Left | 0 | 0 to 100 % | yes |  |
| Crop Top | 0 | 0 to 100 % | yes |  |
| Crop Right | 0 | 0 to 100 % | yes |  |
| Crop Bottom | 0 | 0 to 100 % | yes |  |
| Flip Horizontal | off | on, off | no |  |
| Flip Vertical | off | on, off | no |  |

#### Mirror

`razor.distort.mirror`, Distort

Reflects one side of the picture onto the other across a line through the center. Angle 0 copies the left half onto the right.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Reflection Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Reflection Angle | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | 0 mirrors left onto right, 90 top onto bottom, 180 right onto left. |

#### Lens Distortion

`razor.distort.lens`, Distort

Barrel (fisheye bulge, positive) or pincushion (negative) distortion. Positive values with Fill on give a GoPro-style look; small negative values undo a wide-angle bulge.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Curvature | 30 | -100 to 100 | yes |  |
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Fill Frame | off | on, off | no | Zoom in so barrel distortion leaves no empty corners. |

#### Chroma Key

`razor.key.chroma`, Keying

Removes a green or blue screen. Set Key Color to the screen (an eyedropper sample works best), raise Tolerance until the screen is gone, then use Softness for edges and Spill to clean the green fringe. Turn on View Matte to check the cutout.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Key Color | #00b140 | color | yes |  |
| Tolerance | 35 | 0 to 100 % | yes | How far from the key color still gets removed. |
| Edge Softness | 15 | 0 to 100 % | yes | Width of the fade between keyed and kept. |
| Spill Suppression | 50 | 0 to 100 % | yes | Pulls the screen's color cast out of hair and edges. |
| Choke | 0 | -10 to 10 px (slider), -50 to 50 typed | yes | Positive shrinks the matte (eats fringes), negative grows it. |
| View Matte | off | on, off | no | Show the matte in black and white: white is kept. |

#### Luma Key

`razor.key.luma`, Keying

Makes dark areas transparent (or bright ones with Invert). Use it for overlays shot on black, like fire, smoke, light leaks or sparks.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Threshold | 10 | 0 to 100 % | yes | Brightness below which the picture goes transparent. |
| Softness | 10 | 0 to 100 % | yes |  |
| Invert | off | on, off | no | Key out bright areas instead of dark ones. |
| View Matte | off | on, off | no |  |

#### Stabilize

`razor.distort.stabilize`, Stabilize, needs a pass on the render helper first

Smooths shaky handheld footage. The helper analyzes the clip's camera motion first; this then moves, turns and zooms each frame onto a smoothed path. Locked mode makes it look like a tripod shot.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Motion Data | none | file | no | Camera path written by the stabilize analysis job. Filled in automatically. |
| Result | smooth | smooth, locked | no | Smooth keeps intended pans and removes shake; Locked removes all camera motion. |
| Smoothness | 1.5 | 0 to 6 s (slider), 0 to 20 typed | no | Length of the smoothing window in seconds; longer is steadier but zooms in more. |
| Strength | 100 | 0 to 100 % | yes |  |
| Auto Zoom | on | on, off | no | Zoom in just enough to hide the moving edges, constant over the clip. |
| Extra Zoom | 0 | 0 to 20 % (slider), 0 to 100 typed | yes |  |

### Color tools

#### Basic Correction

`razor.color.basic`, Color

Exposure, contrast, highlights, shadows, whites, blacks, temperature, tint, saturation and vibrance, like Lumetri Basic. Start every correction here: fix white balance with temperature and tint, set exposure, then shape the tones.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Exposure | 0 | -5 to 5 stops | yes | Brightness in stops of light, applied in linear light like opening the lens. +1 doubles the light, -1 halves it. |
| Contrast | 0 | -100 to 100 | yes | Spreads tones away from middle gray (positive) or pulls them toward it (negative). Middle gray stays put; positive also deepens color a little, like film. |
| Highlights | 0 | -100 to 100 | yes | Brightens (positive) or darkens (negative) the bright areas only. Negative brings back blown skies and ice. |
| Shadows | 0 | -100 to 100 | yes | Brightens (positive) or darkens (negative) the dark areas only. Positive opens up faces under helmets and in shade. |
| Whites | 0 | -100 to 100 | yes | Moves the white point. Positive pushes the brightest tones toward clipping, negative pulls them down. |
| Blacks | 0 | -100 to 100 | yes | Moves the black point. Negative crushes the darkest tones to pure black, positive lifts them for a milky look. |
| Temperature | 0 | -100 to 100 | yes | White balance on the blue/yellow axis. Positive warms (more orange), negative cools (more blue). Use it to fix indoor or rink lighting. |
| Tint | 0 | -100 to 100 | yes | White balance on the green/magenta axis. Positive adds magenta, negative adds green. Positive fixes the green cast of fluorescent lights. |
| Saturation | 100 | 0 to 200 % | yes | Color intensity of every pixel. 0 is black and white, 100 unchanged, 200 doubles. |
| Vibrance | 0 | -100 to 100 | yes | Smart saturation: boosts muted colors more than already-saturated ones and protects skin tones. Safer than saturation for people. |

#### Color Wheels

`razor.color.wheels`, Color

Lift, gamma, gain and offset wheels like Resolve's primaries. Each wheel has a color puck (Vec2, angle = hue as on the vectorscope, distance = strength) and a luma slider. Lift moves the shadows, gamma the midtones, gain the highlights, offset everything.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Lift | 0, 0 | -1 to 1 | yes | Color push in the shadows; white stays fixed. Puck [x, y]: angle is hue as on the vectorscope (red up-left, blue right, green down-left), distance 0..1 is strength. |
| Lift Luma | 0 | -1 to 1 | yes | Raises (positive) or lowers (negative) the blacks and shadows while white stays fixed. 0.1 is a visible lift. |
| Gamma | 0, 0 | -1 to 1 | yes | Color push in the midtones; black and white stay fixed. Puck [x, y]: angle is hue as on the vectorscope, distance is strength. |
| Gamma Luma | 0 | -1 to 1 | yes | Brightens (positive) or darkens (negative) the midtones without moving black or white. 0.2 is a clear change. |
| Gain | 0, 0 | -1 to 1 | yes | Color push in the highlights; black stays black. Puck [x, y]: angle is hue as on the vectorscope, distance is strength. |
| Gain Luma | 0 | -1 to 1 | yes | Multiplies the picture: 1 doubles it, -1 halves it. Brightens or darkens the highlights most; black stays black. |
| Offset | 0, 0 | -1 to 1 | yes | Shifts the color of every tone equally, like changing the light's color. Puck [x, y]: angle is hue as on the vectorscope, distance 1 is about one stop of color. |
| Offset Luma | 0 | -4 to 4 stops | yes | Shifts every tone up or down in stops, like exposure applied in log. |
| Saturation | 100 | 0 to 200 % | yes | Master saturation after the wheels. 0 is black and white, 100 unchanged. |

#### RGB Curves

`razor.color.curves`, Color

Tone curves: a master curve on all channels, then red, green and blue curves. Points are [input, output] in 0..1 display values; the identity is [[0,0],[1,1]]. An S shape adds contrast, raising the middle brightens the midtones.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Master | straight line | curve | yes | Applied to R, G and B together. [[0,0],[0.25,0.2],[0.75,0.8],[1,1]] is a gentle S contrast curve. |
| Red | straight line | curve | yes | Red channel after the master curve. Raising it adds red, lowering it adds cyan. |
| Green | straight line | curve | yes | Green channel after the master curve. Raising it adds green, lowering it adds magenta. |
| Blue | straight line | curve | yes | Blue channel after the master curve. Raising it adds blue, lowering it adds yellow. |

#### Hue Curves

`razor.color.hue_curves`, Color

Hue vs saturation, hue vs hue, hue vs luma, luma vs saturation and saturation vs saturation, like Resolve's curves. Every curve is a flat line at y = 0.5 when it does nothing. Hue x positions: 0 red, 0.083 orange, 0.167 yellow, 0.333 green, 0.5 cyan, 0.667 blue, 0.833 magenta, 1 red again.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Hue vs Sat | flat | curve | yes | Saturation of each hue: y 0.5 unchanged, 0 gray, 1 double. Example: a point at [0.33, 0.2] mutes greens. Wraps around. |
| Hue vs Hue | flat | curve | yes | Shifts the hue of colors at x by (y - 0.5) turns: 0.55 turns them 18 deg toward the next hue (red toward yellow). Wraps around. |
| Hue vs Luma | flat | curve | yes | Brightens (y above 0.5) or darkens (below) colors of hue x, up to 1.5 stops at 0 or 1. Grays are not touched. Wraps around. |
| Luma vs Sat | flat | curve | yes | Saturation by brightness: x 0 is black, 1 white; y 0.5 unchanged, 0 gray. Lower the ends to clean up colored shadows and highlights. |
| Sat vs Sat | flat | curve | yes | Saturation by current saturation: x 0 is gray, 1 fully saturated; y 0.5 unchanged. Raise the left side to boost muted colors only. |

#### LUT

`razor.color.lut`, Color

Applies a .cube LUT (1D or 3D, any size) to the clip's display (Rec.709 / sRGB) values, with an intensity mix. Use for camera log conversions and downloaded looks.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| LUT File | none | file | no | Path to a .cube file. Empty means no LUT. |
| Intensity | 100 | 0 to 100 % | yes | How much of the LUT shows: 100 full, 50 halfway between the original and the LUT. |

#### Creative

`razor.color.creative`, Color

Lumetri-style Creative section: a built-in look with intensity, faded film, sharpen, vibrance, saturation and split toning (shadow and highlight tint). Looks: teal_orange (blockbuster teal shadows, orange skin), faded_film (lifted blacks, soft muted color), warm, cool, mono_contrast (punchy black and white), bleach_bypass (gritty, low saturation, high contrast).

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Look | none | none, teal_orange, faded_film, warm, cool, mono_contrast, bleach_bypass | no | Built-in look applied first. none turns it off. |
| Intensity | 100 | 0 to 100 % | yes | Strength of the look: 100 full, 0 off. |
| Faded Film | 0 | 0 to 100 | yes | Lifts the blacks and softens the shadows for a washed-out film print look. 20 to 40 is typical. |
| Sharpen | 0 | 0 to 100 | yes | Sharpens edges. 15 to 30 is subtle; high values look crunchy. |
| Vibrance | 0 | -100 to 100 | yes | Boosts muted colors more than saturated ones and protects skin. |
| Saturation | 100 | 0 to 200 % | yes | Overall saturation after the look. 100 unchanged. |
| Shadow Tint | 0, 0 | -1 to 1 | yes | Color added to the shadows (split toning). Puck [x, y]: angle is hue as on the vectorscope, distance is strength; 0.3 is noticeable. |
| Highlight Tint | 0, 0 | -1 to 1 | yes | Color added to the highlights (split toning). Puck [x, y]: angle is hue as on the vectorscope, distance is strength. |
| Tint Balance | 0 | -100 to 100 | yes | Moves the split between the shadow and highlight tints. Positive gives the highlight tint more of the picture. |

#### HSL Qualifier

`razor.color.qualifier`, Color

Grade just one color: select pixels by hue, saturation and luma (center, width, softness), clean up the matte, then apply a small grade (exposure, saturation, hue shift, temperature, tint) only inside the selection. Turn on show_matte to see the selection in white.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Use Hue | on | on, off | no | Select by hue. |
| Hue Center | 25 | 0 to 360 deg | yes | Hue to select: 0 red, 25 orange and skin, 60 yellow, 120 green, 180 cyan, 240 blue, 300 magenta. |
| Hue Width | 40 | 0 to 360 deg | yes | Full width of the fully selected hue range. |
| Hue Softness | 20 | 0 to 180 deg | yes | Fade-out beyond the width on each side. |
| Use Saturation | on | on, off | no | Select by saturation. Keeps grays out of a hue selection. |
| Sat Center | 60 | 0 to 100 % | yes | Saturation to select (0 gray, 100 fully saturated). |
| Sat Width | 80 | 0 to 100 % | yes | Full width of the selected saturation range. |
| Sat Softness | 10 | 0 to 100 % | yes | Fade-out beyond the width on each side. |
| Use Luma | on | on, off | no | Select by brightness. |
| Luma Center | 50 | 0 to 100 % | yes | Brightness to select (0 black, 100 white). |
| Luma Width | 100 | 0 to 100 % | yes | Full width of the selected brightness range; 100 with center 50 selects all. |
| Luma Softness | 10 | 0 to 100 % | yes | Fade-out beyond the width on each side. |
| Matte Blur | 1 | 0 to 50 px | yes | Blurs the selection to remove noise and soften its edges. |
| Clean Black | 0 | 0 to 100 | yes | Drops weak, speckly parts of the selection (applied after the blur). |
| Clean White | 0 | 0 to 100 | yes | Fills in nearly-selected parts so the selection is solid. |
| Invert | off | on, off | no | Grade everything except the selection. |
| Show Matte | off | on, off | no | Shows the selection as white on black instead of the picture. |
| Exposure | 0 | -3 to 3 stops | yes | Brightness of the selection in stops. |
| Saturation | 100 | 0 to 200 % | yes | Saturation of the selection. 0 makes it gray. |
| Hue Shift | 0 | -180 to 180 deg | yes | Rotates the selection's hue. Positive goes red toward yellow toward green. |
| Temperature | 0 | -100 to 100 | yes | Warms (positive) or cools (negative) the selection. |
| Tint | 0 | -100 to 100 | yes | Adds magenta (positive) or green (negative) to the selection. |

#### Vignette

`razor.color.vignette`, Color

Darkens (negative amount) or lightens (positive) the edges of the frame to pull the eye to the center, like Lumetri's vignette.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 0 | -100 to 100 | yes | Negative darkens the edges, positive lightens them. -30 is a classic subtle vignette. |
| Midpoint | 50 | 0 to 100 | yes | How far the vignette reaches in: low values cover more of the frame. |
| Roundness | 0 | -100 to 100 | yes | Shape: 100 is a circle, 0 an oval matching the frame, -100 a rounded rectangle. |
| Feather | 50 | 0 to 100 | yes | Softness of the vignette edge. 0 is a hard edge. |

#### Black & White

`razor.color.bw`, Color

Converts to black and white with a channel mix, like a colored filter on black and white film. More red brightens skin and darkens blue sky; more blue does the opposite.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 100 | 0 to 100 % | yes | 100 is fully black and white, lower keeps some color. |
| Red | 21 | -100 to 200 % | yes | How much the red channel contributes to brightness. |
| Green | 72 | -100 to 200 % | yes | How much the green channel contributes to brightness. |
| Blue | 7 | -100 to 200 % | yes | How much the blue channel contributes to brightness. The defaults (21, 72, 7) are true luminance. |

#### Tint

`razor.color.tint`, Color

Maps the picture's brightness onto two colors: black becomes map_black, white becomes map_white (a duotone). Amount mixes it with the original.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Map Black To | #000000 | color | yes | Color the darkest tones become. |
| Map White To | #ffffff | color | yes | Color the brightest tones become. |
| Amount | 100 | 0 to 100 % | yes | How much of the tint shows. |

#### Match Color

`razor.color.match`, Color

Matches this clip's color and brightness to a reference frame by mapping the mean and spread of each Oklab (L, a, b) channel from the source stats to the reference stats. The Match Color tool fills the src_* and ref_* values from razor_color::frame_stats; edit only amount and match_luma by hand.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Source L Mean | 0.5 | 0 to 1 | no | Source frame mean lightness (Oklab L). |
| Source a Mean | 0 | -0.5 to 0.5 | no | Source frame mean green-red (Oklab a). |
| Source b Mean | 0 | -0.5 to 0.5 | no | Source frame mean blue-yellow (Oklab b). |
| Source L Spread | 0.2 | 0 to 1 | no | Source frame lightness standard deviation. |
| Source a Spread | 0.05 | 0 to 1 | no | Source frame a standard deviation. |
| Source b Spread | 0.05 | 0 to 1 | no | Source frame b standard deviation. |
| Reference L Mean | 0.5 | 0 to 1 | no | Reference frame mean lightness (Oklab L). |
| Reference a Mean | 0 | -0.5 to 0.5 | no | Reference frame mean green-red (Oklab a). |
| Reference b Mean | 0 | -0.5 to 0.5 | no | Reference frame mean blue-yellow (Oklab b). |
| Reference L Spread | 0.2 | 0 to 1 | no | Reference frame lightness standard deviation. |
| Reference a Spread | 0.05 | 0 to 1 | no | Reference frame a standard deviation. |
| Reference b Spread | 0.05 | 0 to 1 | no | Reference frame b standard deviation. |
| Amount | 100 | 0 to 100 % | yes | How much of the match to apply. |
| Match Brightness | on | on, off | no | Also match brightness and contrast, not only color. |

#### Auto Color

`razor.color.auto`, Color

One-click auto white balance and levels. razor_color::auto_params fills the gains (white balance), black, white and gamma (levels) from the frame's statistics; lower amount to soften it.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Red Gain | 1 | 0.25 to 4 | yes | White balance multiplier for red, in linear light. |
| Green Gain | 1 | 0.25 to 4 | yes | White balance multiplier for green, in linear light. |
| Blue Gain | 1 | 0.25 to 4 | yes | White balance multiplier for blue, in linear light. |
| Black Level | 0 | -0.2 to 0.5 | yes | Display value that becomes pure black. |
| White Level | 1 | 0.3 to 1.5 | yes | Display value that becomes pure white. |
| Gamma | 1 | 0.3 to 3 | yes | Midtone gamma after levels; above 1 brightens the mids. |
| Amount | 100 | 0 to 100 % | yes | How much of the auto correction to apply. |

### Video transitions

#### Cross Dissolve

`razor.transition.cross_dissolve`, Transition

Fades one clip into the next. The default, invisible-feeling transition.

No settings.

#### Dip to Black

`razor.transition.dip_to_black`, Transition

Fades out to black, then up into the next clip. Marks a change of scene or time; also the usual fade in from or out to black at the start or end.

No settings.

#### Dip to White

`razor.transition.dip_to_white`, Transition

Fades out to white, then into the next clip. Reads as a flash, a memory or a bright reveal.

No settings.

#### Additive Dissolve

`razor.transition.additive_dissolve`, Transition

Dissolve that adds the two clips together, so the middle blows out brighter. A punchier, flashier cross dissolve.

No settings.

#### Film Dissolve

`razor.transition.film_dissolve`, Transition

Cross dissolve blended in linear light, like a film optical. Smoother than Cross Dissolve between very bright and dark shots.

No settings.

#### Wipe

`razor.transition.wipe`, Transition

A straight edge sweeps across and reveals the next clip.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Direction the edge travels: 0 left to right, 90 top to bottom, 180 right to left. |
| Softness | 0 | 0 to 50 % (slider), 0 to 100 typed | yes | Width of the soft edge, as a percent of the frame. |

#### Clock Wipe

`razor.transition.clock_wipe`, Transition

A clock hand sweeps around and reveals the next clip.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Start Angle | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Where the hand starts: 0 is 12 o'clock, 90 is 3 o'clock. |
| Counterclockwise | off | on, off | no |  |
| Softness | 0 | 0 to 50 % (slider), 0 to 100 typed | yes | Width of the soft edge, as a percent of the frame. |

#### Iris Round

`razor.transition.iris_round`, Transition

The next clip opens in a growing circle.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Softness | 0 | 0 to 50 % (slider), 0 to 100 typed | yes | Width of the soft edge, as a percent of the frame. |

#### Iris Box

`razor.transition.iris_box`, Transition

The next clip opens in a growing rectangle the shape of the frame.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Softness | 0 | 0 to 50 % (slider), 0 to 100 typed | yes | Width of the soft edge, as a percent of the frame. |

#### Push

`razor.transition.push`, Transition

The next clip pushes the current one off screen. Direction is where the picture moves (left = the new clip comes in from the right, like a swipe).

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | left | left, right, up, down | no |  |
| Ease In and Out | on | on, off | no |  |

#### Slide

`razor.transition.slide`, Transition

The next clip slides in over the current one, which stays put. Direction is where the new clip moves.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | left | left, right, up, down | no |  |
| Ease In and Out | on | on, off | no |  |

#### Zoom

`razor.transition.zoom`, Transition

Fast zoom with zoom blur that cuts to the next clip at full speed; mirrored edges fill the frame. In pushes into the shot, Out pulls back. Popular in reels.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | in | in, out | no |  |
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Blur | 100 | 0 to 200 % | yes |  |

#### Whip

`razor.transition.whip`, Transition

Whip pan: a fast push with heavy motion blur, like the camera flicked to the next shot.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | left | left, right, up, down | no |  |
| Blur | 100 | 0 to 200 % | yes |  |

#### Luma Fade

`razor.transition.luma_fade`, Transition

The next clip appears through its brightest areas first (darkest with Invert), like light burning through.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Softness | 20 | 0 to 50 % (slider), 0 to 100 typed | yes | Width of the soft edge, as a percent of the frame. |
| Invert | off | on, off | no | Reveal the darkest areas first. |

### Audio transitions

#### Constant Power

`razor.transition.audio_crossfade`, Transition

Audio crossfade that keeps loudness even through the cut.

No settings.

#### Constant Gain

`razor.transition.audio_constant_gain`, Transition

Audio crossfade with straight-line gain. Can dip slightly in the middle; use it when constant power sounds too loud at the cut.

No settings.

#### Exponential Fade

`razor.transition.audio_exponential`, Transition

Audio fade that sounds smooth to the ear: the outgoing clip drops away quickly and the incoming one swells in late. Best for fading to or from silence.

No settings.

### Generators

#### Color Matte

`razor.gen.solid`, Generate

A solid color filling the frame.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Color | #000000 | color | yes |  |

#### Linear Gradient

`razor.gen.linear_gradient`, Generate

Smooth blend between two colors along a line. Use for backgrounds behind titles or as a sky or vignette layer.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Start | 0.5, 0 | x, y in frame units | yes | Where Start Color is pure, normalized frame coordinates. |
| Start Color | #1a1a1f | color | yes |  |
| End | 0.5, 1 | x, y in frame units | yes |  |
| End Color | #000000 | color | yes |  |
| Blend in Linear Light | off | on, off | no | On: brighter, more physical midpoint. Off: the usual even-looking blend. |
| Dither | on | on, off | no | Tiny noise that stops the gradient banding after export. |

#### Radial Gradient

`razor.gen.radial_gradient`, Generate

Blend from an inner color at the center to an outer color in a circle. Good for spotlight backgrounds.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Radius | 100 | 0 to 200 % (slider), 0 to 1000 typed | yes | Percent of half the frame diagonal; 100 reaches the corners from the middle. |
| Inner Color | #40404d | color | yes |  |
| Outer Color | #000000 | color | yes |  |
| Blend in Linear Light | off | on, off | no |  |
| Dither | on | on, off | no |  |

#### Bars

`razor.gen.bars`, Generate

Color bars test pattern: SMPTE 75% bars with PLUGE, or full 100% bars.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Pattern | smpte | smpte, full | no |  |

#### Noise

`razor.gen.noise`, Generate

Animated noise: TV static at scale 1, cloudy texture at bigger scales. Use as a texture overlay (blend mode) or a glitch background.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Scale | 1 | 1 to 200 px (slider), 0 to 2000 typed | yes | Size of the noise features; 1 or less is per-pixel static. |
| Detail | 3 | 1 to 6 | no | Layers of finer noise on top (only above scale 1). |
| Color Noise | off | on, off | no |  |
| Contrast | 100 | 0 to 400 % | yes |  |
| Brightness | 50 | 0 to 100 % | yes |  |
| Animate | on | on, off | no |  |
| Seed | 0 | 0 to 100000 | no |  |

#### Checkerboard

`razor.gen.checkerboard`, Generate

Two-color checkerboard. Use as a pattern background or to check transparency and scaling.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Square Size | 60 | 4 to 400 px (slider), 1 to 2000 typed | yes |  |
| Color A | #ffffff | color | yes |  |
| Color B | #000000 | color | yes |  |
| Anchor | 0.5, 0.5 | x, y in frame units | yes | A square corner sits here. |

#### Countdown Leader

`razor.gen.countdown`, Generate

Film-style countdown: a sweeping hand, rings, crosshair and a big number counting down once a second, then black.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Start Number | 8 | 1 to 99 | no |  |
| Background | #6b6b6b | color | yes |  |
| Sweep Color | #9e9e9e | color | yes |  |
| Line Color | #f2f2f2 | color | yes |  |
| Number Color | #0d0d0d | color | yes |  |

### Audio effects

#### Gain

`razor.audio.gain`, Audio

Plain gain in dB.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Gain | 0 | -96 to 24 dB | yes |  |

#### Parametric EQ

`razor.audio.eq`, Audio

Six-band parametric EQ with a high-pass and a low-pass filter. Every band starts at 0 dB, so only the bands you change do anything. Use the high-pass at 80 to 100 Hz to clean rumble from voice, cut 200 to 400 Hz for mud, boost 3 to 5 kHz for presence.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| High-Pass | off | on, off | no | Turn on the high-pass (low cut) filter. |
| High-Pass Frequency | 80 | 20 to 500 Hz (slider), 10 to 2000 typed | yes | Everything below this is cut. |
| High-Pass Slope | 24 | 12, 24, 48 | no | Steepness in dB per octave. |
| Low-Pass | off | on, off | no | Turn on the low-pass (high cut) filter. |
| Low-Pass Frequency | 16000 | 200 to 22000 Hz | yes | Everything above this is cut. |
| Low-Pass Slope | 24 | 12, 24, 48 | no | Steepness in dB per octave. |
| Band 1 | on | on, off | no | Band on or off. |
| Band 1 Type | low_shelf | bell, low_shelf, high_shelf, notch | no | bell boosts or cuts around the frequency; low_shelf and high_shelf move everything below or above it; notch removes a narrow slice. |
| Band 1 Frequency | 100 | 20 to 20000 Hz | yes | Center (bell, notch) or corner (shelves) frequency. |
| Band 1 Gain | 0 | -24 to 24 dB | yes | Boost or cut. 0 dB leaves the band alone. |
| Band 1 Q | 1 | 0.3 to 10 (slider), 0.1 to 20 typed | yes | Width: higher is narrower. 0.7 is broad, 4 is surgical. |
| Band 2 | on | on, off | no | Band on or off. |
| Band 2 Type | bell | bell, low_shelf, high_shelf, notch | no | bell boosts or cuts around the frequency; low_shelf and high_shelf move everything below or above it; notch removes a narrow slice. |
| Band 2 Frequency | 250 | 20 to 20000 Hz | yes | Center (bell, notch) or corner (shelves) frequency. |
| Band 2 Gain | 0 | -24 to 24 dB | yes | Boost or cut. 0 dB leaves the band alone. |
| Band 2 Q | 1 | 0.3 to 10 (slider), 0.1 to 20 typed | yes | Width: higher is narrower. 0.7 is broad, 4 is surgical. |
| Band 3 | on | on, off | no | Band on or off. |
| Band 3 Type | bell | bell, low_shelf, high_shelf, notch | no | bell boosts or cuts around the frequency; low_shelf and high_shelf move everything below or above it; notch removes a narrow slice. |
| Band 3 Frequency | 1000 | 20 to 20000 Hz | yes | Center (bell, notch) or corner (shelves) frequency. |
| Band 3 Gain | 0 | -24 to 24 dB | yes | Boost or cut. 0 dB leaves the band alone. |
| Band 3 Q | 1 | 0.3 to 10 (slider), 0.1 to 20 typed | yes | Width: higher is narrower. 0.7 is broad, 4 is surgical. |
| Band 4 | on | on, off | no | Band on or off. |
| Band 4 Type | bell | bell, low_shelf, high_shelf, notch | no | bell boosts or cuts around the frequency; low_shelf and high_shelf move everything below or above it; notch removes a narrow slice. |
| Band 4 Frequency | 2500 | 20 to 20000 Hz | yes | Center (bell, notch) or corner (shelves) frequency. |
| Band 4 Gain | 0 | -24 to 24 dB | yes | Boost or cut. 0 dB leaves the band alone. |
| Band 4 Q | 1 | 0.3 to 10 (slider), 0.1 to 20 typed | yes | Width: higher is narrower. 0.7 is broad, 4 is surgical. |
| Band 5 | on | on, off | no | Band on or off. |
| Band 5 Type | bell | bell, low_shelf, high_shelf, notch | no | bell boosts or cuts around the frequency; low_shelf and high_shelf move everything below or above it; notch removes a narrow slice. |
| Band 5 Frequency | 6000 | 20 to 20000 Hz | yes | Center (bell, notch) or corner (shelves) frequency. |
| Band 5 Gain | 0 | -24 to 24 dB | yes | Boost or cut. 0 dB leaves the band alone. |
| Band 5 Q | 1 | 0.3 to 10 (slider), 0.1 to 20 typed | yes | Width: higher is narrower. 0.7 is broad, 4 is surgical. |
| Band 6 | on | on, off | no | Band on or off. |
| Band 6 Type | high_shelf | bell, low_shelf, high_shelf, notch | no | bell boosts or cuts around the frequency; low_shelf and high_shelf move everything below or above it; notch removes a narrow slice. |
| Band 6 Frequency | 10000 | 20 to 20000 Hz | yes | Center (bell, notch) or corner (shelves) frequency. |
| Band 6 Gain | 0 | -24 to 24 dB | yes | Boost or cut. 0 dB leaves the band alone. |
| Band 6 Q | 1 | 0.3 to 10 (slider), 0.1 to 20 typed | yes | Width: higher is narrower. 0.7 is broad, 4 is surgical. |

#### Compressor

`razor.audio.compressor`, Audio

Evens out loud and quiet parts. Anything above the threshold is turned down by the ratio. For voice try threshold -20 dB, ratio 3, attack 10 ms, release 120 ms, then add makeup gain.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Threshold | -20 | -60 to 0 dB | yes | Level where compression starts. |
| Ratio | 3 | 1 to 20 :1 | yes | 4 means 4 dB over the threshold comes out as 1 dB over. |
| Attack | 10 | 0.1 to 200 ms | yes | How fast it clamps down on a loud sound. |
| Release | 120 | 5 to 2000 ms | yes | How fast it lets go after. |
| Knee | 6 | 0 to 24 dB | yes | Soft knee width; 0 is a hard knee. |
| Makeup Gain | 0 | -12 to 24 dB | yes | Gain added after compression to win the level back. |
| Mix | 100 | 0 to 100 % | yes | Below 100% blends in the uncompressed signal (parallel compression). |

#### Limiter

`razor.audio.limiter`, Audio

Brick-wall limiter with lookahead: nothing gets past the ceiling, including peaks between samples. Put it last on the master to stop clipping; raise input gain to make things louder.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Input Gain | 0 | 0 to 24 dB | yes | Gain pushed into the limiter. |
| Ceiling | -1 | -24 to 0 dB | yes | Highest level the output can reach. -1 dB is safe for streaming services. |
| Release | 60 | 1 to 1000 ms | yes | How fast gain comes back after a peak. |
| Lookahead | 1.5 | 0 to 10 ms | no | How far ahead it looks for peaks. Adds this much delay, compensated on the timeline. |
| True Peak | on | on, off | no | Also catch peaks between samples (4x oversampled detection). |

#### Noise Gate

`razor.audio.gate`, Audio

Mutes the signal when it falls below the threshold, so room noise between words or hits disappears. Set the threshold just above the noise floor.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Threshold | -45 | -90 to 0 dB | yes | Below this the gate closes. |
| Range | -60 | -96 to 0 dB | yes | How far the gate turns things down when closed. |
| Attack | 1 | 0.05 to 100 ms | yes | How fast it opens. |
| Hold | 60 | 0 to 1000 ms | yes | How long it stays open after the signal drops. |
| Release | 150 | 5 to 2000 ms | yes | How fast it closes. |

#### Noise Removal

`razor.audio.denoise`, Audio

Removes steady background noise (fans, hiss, traffic, room tone) from speech with the RNNoise neural model. Runs live. Works best on voice; lower the amount if words sound watery.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 100 | 0 to 100 % | yes | How much of the noise to remove. 100% is all of it; lower blends the original back in. |

#### De-Esser

`razor.audio.deesser`, Audio

Turns down harsh s and sh sounds in voice without touching the rest. Lower the threshold until the sibilance calms down.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Frequency | 6000 | 2000 to 12000 Hz | yes | Sibilance lives above this frequency; 5 to 7 kHz for most voices. |
| Threshold | -30 | -60 to 0 dB | yes | Sibilance louder than this gets reduced. |
| Max Reduction | 10 | 0 to 24 dB | yes | Most it will turn the s sounds down. |

#### Hum Removal

`razor.audio.hum`, Audio

Notches out electrical hum and its harmonics. 60 Hz in North America, 50 Hz in Europe and most of the rest of the world.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Frequency | 60 | 50, 60 | no | Mains frequency of the hum. |
| Harmonics | 4 | 1 to 8 | no | How many multiples of the hum frequency to remove too. |
| Narrowness | 30 | 5 to 100 | yes | Higher is a narrower notch that touches less of the audio. |
| Amount | 100 | 0 to 100 % | yes |  |

#### Reverb

`razor.audio.reverb`, Audio

Room reverb (Freeverb style). Small room size and low wet for a touch of space; big room size for a hall.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Room Size | 50 | 0 to 100 % | yes |  |
| Damping | 50 | 0 to 100 % | yes | How fast high frequencies die away in the tail. |
| Width | 100 | 0 to 100 % | yes | Stereo width of the tail. |
| Pre-Delay | 10 | 0 to 200 ms | yes | Gap before the reverb starts. |
| Wet | 25 | 0 to 100 % | yes | Reverb level. |
| Dry | 100 | 0 to 100 % | yes | Original signal level. |

#### Delay

`razor.audio.delay`, Audio

Echo. Time sets the gap between repeats, feedback how many repeats there are.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Time | 250 | 1 to 2000 ms | yes |  |
| Feedback | 35 | 0 to 95 % | yes | How much of each echo feeds the next. |
| Mix | 30 | 0 to 100 % | yes |  |
| Tone | 6000 | 500 to 20000 Hz | yes | Echoes get darker above this frequency. |
| Ping-Pong | off | on, off | no | Echoes bounce between left and right. |

#### Bass and Treble

`razor.audio.tone`, Audio

Simple bass and treble shelves, like a stereo's tone knobs.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Bass | 0 | -15 to 15 dB | yes |  |
| Bass Frequency | 120 | 40 to 500 Hz | yes |  |
| Treble | 0 | -15 to 15 dB | yes |  |
| Treble Frequency | 8000 | 2000 to 16000 Hz | yes |  |

<!-- END GENERATED -->
