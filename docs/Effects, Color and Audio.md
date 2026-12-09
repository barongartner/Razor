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
- **Helper pass** means the effect needs work on the render helper before it can draw or play. Until that lands, the clip plays without the effect. See `The Render Helper.md`.

## Where things live

- **Built into every clip:** Transform, Opacity, Volume and Pan are on every item already. You never add them. They're at the top of the inspector.
- **Video effects and color tools** stack on a clip in order, top to bottom. Drag to reorder. Put them on an adjustment layer to hit every track below it at once.
- **Transitions** sit on a cut between two clips, or on the start or end of one clip.
- **Generators** are clips of their own. They don't need any media.
- **Audio effects** stack on a clip, a track or the master bus.

Two names appear twice on purpose. The built-in **Transform** (`razor.transform`) moves the clip itself. The **Transform** effect (`razor.distort.transform`) does the same thing as a stackable effect, which is what you want on an adjustment layer for a zoom or a shake across several clips.

## The packs

- **Reels pack** (`razor.extra.*`): the effects, transitions and generators short-form video uses. Effects like RGB Split, Glitch, VHS, Camera Shake, Zoom Punch, Light Leak, Lens Flare, Duotone, Halftone, Speed Lines, Tilt-Shift, Flash and Strobe. Transitions like Whip Pan, Spin, Shape Wipe (circle, diamond, star, heart), Doors, Ink, Slide Bounce and 3D Flip. Generators like Animated Gradient, Film Grain Overlay, Bokeh and Grid. They all run live on your GPU. Outline Glow needs a clip with transparency, like a keyed shot or an AI cutout.
- **Audio pack**: Pitch Shift, Multiband Compressor, Transient Shaper, Vocal Enhancer, Telephone / Radio, Loudness Match, Sidechain Ducker, Stereo Width, Mono Maker, Chorus, Flanger, Phaser, Saturation, Bitcrusher, Low and High Shelf, Notch and Room Tone Fill. They all run live on your PC.

## AI audio: Enhance Speech and Isolate Voice

- **Enhance Speech** makes dialogue sound clean and close-miked: noise, hum and room echo go. Use it on talking clips, not music. Strength is 80% to start.
- **Isolate Voice** splits a clip into voice and everything else, then lets you set each level. Background at -30 dB is the start; -96 removes it. **Fast** quality (default) runs faster than real time. **Best** is slower but cleaner.

Both run on the render helper, working on the clip's source sound before speed and other effects. Until the helper has rendered a section, that section plays the original audio and the clip shows as rendering, so playback never stops. Moving the sliders afterwards is instant: nothing renders again, except changing Isolate Voice's quality. Use one of the two per clip. If a clip has both, only the first one counts.

## Color on a slow GPU

When a clip has several color effects in a row (Basic Correction, Wheels, Curves, a LUT and so on), Razor draws them in one pass instead of one per effect, up to 16 at a time. On the R7 that's the difference between a grade that plays and one that stutters. It's automatic, and it looks the same either way. The first time you use a new combination it takes a moment to prepare in the background, and the effects draw one by one until it's ready.

## Things that aren't in the registry

These are part of Razor but aren't effects, so they don't appear in the tables:

- **Text, titles, shapes and captions** are their own clip types with their own inspector. See `Editing.md`.
- **Auto ducking** isn't an effect you add. You pick the music track and the voice track, and Razor writes volume keyframes on the music. You can then move or delete those keyframes like any others. The defaults: the music drops 12 dB, takes 250 ms to go down, 600 ms to come back up, and stays down through pauses shorter than 1.2 seconds so it doesn't bob. With no transcript, Razor finds the talking by listening for activity on the voice track. See `Ask AI.md` for "duck the music".
- **Speed, reverse and freeze frames** are clip properties, not effects. See `Editing.md`.
- **Scopes** (waveform, vectorscope, RGB parade, histogram) and the before and after split view are viewers on the Color page, not effects. They never change your picture.
- **Loudness normalize** measures the clip or the mix and sets its gain to hit a target, -14 LUFS for social by default, without pushing the true peak over the ceiling. The export settings can normalize too: see `Exporting.md`.
- **Title templates and the Speech Generator** are in `Editing.md`.

## The list

<!-- BEGIN GENERATED: razor-docs-gen. Do not edit by hand. -->

### Everything at a glance

121 entries in the registry.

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
| RGB Split | `razor.extra.rgb_split` | Video effects |  |
| Glitch | `razor.extra.glitch` | Video effects |  |
| VHS | `razor.extra.vhs` | Video effects |  |
| Camera Shake | `razor.extra.camera_shake` | Video effects |  |
| Zoom Punch | `razor.extra.zoom_punch` | Video effects |  |
| Light Leak | `razor.extra.light_leak` | Video effects |  |
| Lens Flare | `razor.extra.lens_flare` | Video effects |  |
| Letterbox | `razor.extra.letterbox` | Video effects |  |
| Halftone | `razor.extra.halftone` | Video effects |  |
| Pixel Sort | `razor.extra.pixel_sort` | Video effects |  |
| Speed Lines | `razor.extra.speed_lines` | Video effects |  |
| Tilt-Shift | `razor.extra.tilt_shift` | Video effects |  |
| Outline Glow | `razor.extra.edge_glow` | Video effects |  |
| Flash | `razor.extra.flash` | Video effects |  |
| Strobe | `razor.extra.strobe` | Video effects |  |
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
| Duotone | `razor.extra.duotone` | Color tools |  |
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
| Whip Pan | `razor.extra_transition.whip_pan` | Video transitions |  |
| Glitch | `razor.extra_transition.glitch` | Video transitions |  |
| Zoom Punch | `razor.extra_transition.zoom_punch` | Video transitions |  |
| Spin | `razor.extra_transition.spin` | Video transitions |  |
| Light Leak | `razor.extra_transition.light_leak` | Video transitions |  |
| Flash | `razor.extra_transition.flash` | Video transitions |  |
| Shape Wipe | `razor.extra_transition.shape_wipe` | Video transitions |  |
| Doors | `razor.extra_transition.doors` | Video transitions |  |
| Ink | `razor.extra_transition.ink` | Video transitions |  |
| Slide Bounce | `razor.extra_transition.slide_bounce` | Video transitions |  |
| 3D Flip | `razor.extra_transition.flip` | Video transitions |  |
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
| Animated Gradient | `razor.extra_gen.gradient` | Generators |  |
| Film Grain Overlay | `razor.extra_gen.grain` | Generators |  |
| Bokeh | `razor.extra_gen.bokeh` | Generators |  |
| Grid | `razor.extra_gen.grid` | Generators |  |
| Gain | `razor.audio.gain` | Audio effects |  |
| Audio Channels | `razor.audio.channels` | Audio effects |  |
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
| Enhance Speech | `razor.audio.enhance_speech` | Audio effects | yes |
| Isolate Voice | `razor.audio.isolate_voice` | Audio effects | yes |
| Pitch Shift | `razor.audio.pitch_shift` | Audio effects |  |
| Multiband Compressor | `razor.audio.multiband` | Audio effects |  |
| Vocal Enhancer | `razor.audio.vocal_enhancer` | Audio effects |  |
| Loudness Match | `razor.audio.loudness_match` | Audio effects |  |
| Stereo Width | `razor.audio.stereo_width` | Audio effects |  |
| Mono Maker | `razor.audio.mono` | Audio effects |  |
| Chorus | `razor.audio.chorus` | Audio effects |  |
| Flanger | `razor.audio.flanger` | Audio effects |  |
| Phaser | `razor.audio.phaser` | Audio effects |  |
| Saturation | `razor.audio.saturation` | Audio effects |  |
| Bitcrusher | `razor.audio.bitcrusher` | Audio effects |  |
| Telephone / Radio | `razor.audio.telephone` | Audio effects |  |
| Low Shelf | `razor.audio.low_shelf` | Audio effects |  |
| High Shelf | `razor.audio.high_shelf` | Audio effects |  |
| Notch | `razor.audio.notch` | Audio effects |  |
| Transient Shaper | `razor.audio.transient_shaper` | Audio effects |  |
| Room Tone Fill | `razor.audio.room_tone` | Audio effects |  |
| Sidechain Ducker | `razor.audio.sidechain_duck` | Audio effects |  |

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

#### RGB Split

`razor.extra.rgb_split`, Stylize

Chromatic aberration: pulls the red and blue channels apart so edges get colored fringes. Radial mode grows toward the frame edges like a cheap lens; Linear shifts the whole picture one way. Small amounts (4 to 10 px) add a modern lens feel; big amounts with Jitter sell an impact or a bass hit.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 10 | 0 to 60 px (slider), 0 to 400 typed | yes | Channel offset in pixels (at the frame corners in Radial mode). |
| Mode | radial | radial, linear | no |  |
| Direction | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Linear mode: direction red moves; 0 is to the right. |
| Center | 0.5, 0.5 | x, y in frame units | yes | Radial mode: the point with no split. |
| Jitter | 0 | 0 to 100 % | yes | Random flicker of the amount every frame; 30 to 60 feels nervous and digital. |

#### Glitch

`razor.extra.glitch`, Stylize

Digital glitch: random bands and blocks of the picture jump sideways, channels tear into red and cyan, some blocks posterize. Re-randomizes several times a second. Put it on 2 to 8 frames at a cut or a beat drop; on a long stretch keep Amount low.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 60 | 0 to 100 % | yes | How much of the frame glitches and how far it moves. |
| Block Size | 64 | 0 to 300 px (slider), 0 to 1000 typed | yes | Height of the displaced bands and blocks. |
| Channel Tear | 24 | 0 to 100 px (slider), 0 to 400 typed | yes | How far red and blue tear apart in glitched bands. |
| Changes per Second | 12 | 0 to 60 Hz | yes | How often the glitch pattern changes; 0 freezes it. |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### VHS

`razor.extra.vhs`, Stylize

Worn VHS tape: wobbly lines, a rolling tracking band, color bleeding to the right, tape noise and lifted blacks. Use for throwback edits, intros, or a flashback section.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 100 | 0 to 100 % | yes | Overall strength; 0 is the clean picture. |
| Tracking Errors | 40 | 0 to 100 % | yes | Strength of the rolling distorted band and line tearing. |
| Color Bleed | 8 | 0 to 30 px (slider), 0 to 100 typed | yes | How far color smears to the right of edges. |
| Noise | 35 | 0 to 100 % | yes |  |
| Line Jitter | 2 | 0 to 10 px (slider), 0 to 40 typed | yes | Sideways wobble of each line. |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Camera Shake

`razor.extra.camera_shake`, Distort

Procedural handheld shake with no keyframes: smooth random drift and rotation, with motion blur, zoomed in just enough to hide the edges. Low intensity (5 to 15 px, 1 to 2 Hz) feels handheld; high (40+ px, 6+ Hz) sells a hit, an explosion or a bass drop. Keyframe Intensity for a shake that hits and settles.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Intensity | 14 | 0 to 100 px (slider), 0 to 500 typed | yes | How far the picture moves, in pixels. |
| Rotation | 0.8 | 0 to 10 deg (slider), 0 to 45 typed | yes | Most the picture tilts, in degrees. |
| Frequency | 2 | 0 to 30 Hz | yes | How fast it shakes: 1 to 3 handheld, 6 to 12 violent. |
| Motion Blur | 50 | 0 to 100 % | yes | Blur along the shake movement. |
| Edges | zoom | zoom, mirror | no | zoom: scale up just enough to hide the frame edges. mirror: keep the scale and mirror the picture into the gaps. |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Zoom Punch

`razor.extra.zoom_punch`, Distort

Quick scale pulse on each beat: the picture jumps bigger with a zoom blur and eases back. List the beat times (seconds from the start of the clip), or set BPM for a steady pulse. The go-to effect for cutting a reel to music.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Beat Times | "0" | text | no | Seconds from the clip start, separated by commas, e.g. "0, 0.48, 0.96". With BPM set, the first time is where the pulse starts. |
| BPM | 0 | 0 to 200 BPM (slider), 0 to 400 typed | no | 0 uses only the Beat Times list; above 0 pulses on every beat at this tempo. |
| Amount | 12 | 0 to 40 % (slider), 0 to 100 typed | yes | How much bigger the picture gets on the hit. |
| Decay | 0.25 | 0 to 5 s | yes | Seconds to ease back to normal size. |
| Zoom Blur | 50 | 0 to 200 % | yes |  |
| Center | 0.5, 0.5 | x, y in frame units | yes |  |

#### Light Leak

`razor.extra.light_leak`, Stylize

Film light leaks: warm, slowly drifting glows of light bleeding in from the frame edges, screened over the picture. Gives footage a nostalgic, sunny, analog feel; great over slow-motion, intros and title cards.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Intensity | 100 | 0 to 200 % | yes |  |
| Color A | #ff6b1f | color | yes | Main leak color (deep orange by default). |
| Color B | #ffd173 | color | yes | Second color, used toward the hot centers. |
| Speed | 100 | 0 to 500 % | yes | How fast the leaks drift. |
| Size | 100 | 20 to 400 % | yes | Scale of the light shapes. |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Lens Flare

`razor.extra.lens_flare`, Stylize

Anamorphic lens flare: a bright core with a long horizontal streak and a line of soft ghosts through the frame center. Put it on a stadium light, the sun or a logo reveal; keyframe Position to follow a light.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Position | 0.72, 0.22 | x, y in frame units | yes | Where the light source is, normalized frame coordinates. |
| Intensity | 100 | 0 to 300 % | yes |  |
| Streak Color | #73b3ff | color | yes | Tint of the streak; anamorphic flares are usually blue. |
| Streak Length | 100 | 0 to 300 % | yes | Length of the horizontal streak; 100 spans about the frame width. |
| Glow Size | 120 | 0 to 500 px (slider), 0 to 2000 typed | yes | Radius of the glow around the source. |
| Ghosts | on | on, off | no | Soft colored discs along the line through the center. |

#### Letterbox

`razor.extra.letterbox`, Stylize

Cinematic bars: covers the picture outside a target aspect ratio. Bars go top and bottom when the aspect is wider than the frame, left and right when narrower. 2.39 is the classic widescreen look for a dramatic moment.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Aspect Ratio | 2.39 | 0.5 to 3 :1 (slider), 0.2 to 5 typed | yes | Width divided by height of the visible picture, e.g. 2.39, 1.85, 1, 0.5625. |
| Bar Color | #000000 | color | yes |  |
| Opacity | 100 | 0 to 100 % | yes |  |
| Edge Softness | 0 | 0 to 40 px (slider), 0 to 200 typed | yes |  |
| Offset | 0 | -100 to 100 % | yes | Slides the visible window: -100 to the top (left), 100 to the bottom (right). |

#### Halftone

`razor.extra.halftone`, Stylize

Comic and print look: the picture becomes a grid of dots that grow with darkness. Mono uses one ink color on paper; Color uses angled cyan, magenta, yellow and black screens like a printed magazine.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Dot Spacing | 12 | 0 to 60 px (slider), 0 to 400 typed | yes |  |
| Angle | 45 | -180 to 180 deg (slider), -36000 to 36000 typed | yes |  |
| Mode | mono | mono, color | no |  |
| Ink | #12121a | color | yes | Mono mode dot color. |
| Paper | #f5f0e0 | color | yes |  |
| Mix | 100 | 0 to 100 % | yes |  |

#### Pixel Sort

`razor.extra.pixel_sort`, Stylize

Glitch-art pixel sorting: runs of pixels whose brightness is between the thresholds smear into smooth sorted streaks, dark to bright. Default sorts bright areas downward like melting light. Use on skies, lights and close-ups for an art-glitch look.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Low Threshold | 45 | 0 to 100 % | yes | Pixels darker than this are left alone and break the streaks. |
| High Threshold | 100 | 0 to 100 % | yes | Pixels brighter than this are left alone too. |
| Max Length | 300 | 0 to 800 px (slider), 0 to 2000 typed | yes | Longest streak in pixels. |
| Direction | 90 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Sort direction: 90 is downward, 0 is to the right. |
| Reverse | off | on, off | no | Sort bright to dark instead. |

#### Speed Lines

`razor.extra.speed_lines`, Stylize

Anime speed lines drawn over the picture: Radial streaks rush in toward a clear center (focus on a player at the moment of a shot); Linear streaks race across the frame for motion. Redraws a few times a second so the lines boil.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Mode | radial | radial, linear | no |  |
| Center | 0.5, 0.5 | x, y in frame units | yes | Radial: the clear focus point. |
| Clear Center | 35 | 0 to 100 % | yes | Radial: size of the line-free middle, percent of the half diagonal. |
| Density | 70 | 10 to 200 (slider), 1 to 400 typed | yes | Number of lines (radial) or lanes (linear). |
| Thickness | 8 | 0 to 30 px (slider), 0 to 100 typed | yes |  |
| Color | #ffffff | color | yes |  |
| Opacity | 85 | 0 to 100 % | yes |  |
| Direction | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Linear: direction the streaks travel. |
| Redraws per Second | 12 | 0 to 60 Hz | yes |  |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Tilt-Shift

`razor.extra.tilt_shift`, Blur

Blurs the picture away from a sharp band (or a sharp circle), with a little extra saturation: the miniature-model look on wide shots, or a vignette blur that pulls focus to the middle.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Shape | band | band, radial | no | band: a sharp stripe (tilt-shift). radial: a sharp circle (vignette blur). |
| Focus Center | 0.5, 0.55 | x, y in frame units | yes |  |
| Band Angle | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Band: 0 is a horizontal stripe. |
| Focus Size | 18 | 0 to 100 % | yes | Half-height of the sharp band, or radius of the sharp circle, percent of the frame height. |
| Falloff | 30 | 1 to 100 % | yes | Distance over which the blur ramps up, percent of the frame height. |
| Blur | 28 | 0 to 80 px (slider), 0 to 200 typed | yes | Strongest blur, in pixels. |
| Saturation | 125 | 0 to 200 % | yes | 100 leaves colors alone; tilt-shift miniatures look best around 120 to 140. |

#### Outline Glow

`razor.extra.edge_glow`, Stylize

Sticker outline and neon glow around a cutout: needs a clip with transparency (a keyed or AI-cut-out player). Draws a solid outline around the subject and a soft glow behind it. The classic hype-edit player cutout.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Outline Width | 8 | 0 to 40 px (slider), 0 to 100 typed | yes | 0 for glow only. |
| Outline Color | #ffffff | color | yes |  |
| Glow Size | 40 | 0 to 150 px (slider), 0 to 500 typed | yes | 0 for outline only. |
| Glow Color | #33bfff | color | yes |  |
| Glow Intensity | 120 | 0 to 400 % | yes |  |

#### Flash

`razor.extra.flash`, Stylize

Freeze-frame style flash: the picture blows out to white (or a color) at each listed time and decays back. Put it on a freeze frame, a cut or a beat for impact.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Flash Times | "0" | text | no | Seconds from the clip start, separated by commas, e.g. "0, 1.5". |
| Color | #ffffff | color | yes |  |
| Intensity | 100 | 0 to 100 % | yes |  |
| Decay | 0.35 | 0 to 5 s | yes | Seconds for the flash to fade out. |

#### Strobe

`razor.extra.strobe`, Stylize

Strobe light: the picture flashes to white, black, a color or its negative at a steady rate. Use for a few beats of a drop or a club section; keep it short (photosensitivity).

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Rate | 8 | 0 to 30 Hz | yes | Flashes per second; it snaps to whole frames. |
| On Time | 50 | 1 to 99 % | yes | Percent of each cycle the flash is on. |
| Mode | white | white, black, color, invert, exposure | no |  |
| Color | #ff1a4d | color | yes |  |
| Intensity | 80 | 0 to 100 % | yes |  |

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

#### Duotone

`razor.extra.duotone`, Color

Maps the picture's brightness onto two colors, shadows to one and highlights to the other, like a poster or a Spotify cover. Great with team colors on a title or a hype section.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Shadow Color | #170d52 | color | yes |  |
| Highlight Color | #ff7366 | color | yes |  |
| Contrast | 115 | 0 to 300 % | yes |  |
| Mix | 100 | 0 to 100 % | yes | Blend with the original colors. |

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

#### Whip Pan

`razor.extra_transition.whip_pan`, Transition

Fast camera-whip: both shots slide together with heavy directional motion blur and a sharp ease, like the camera flicked to the next shot. Best at 6 to 12 frames between two moving shots.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | left | left, right, up, down | no | Where the picture moves; left means the new shot comes in from the right. |
| Blur | 100 | 0 to 200 % | yes |  |

#### Glitch

`razor.extra_transition.glitch`, Transition

Digital glitch cut: blocks of the next shot flicker in with channel tearing and displaced bands until it takes over. 6 to 10 frames on a beat.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 80 | 0 to 100 % | yes |  |
| Block Size | 80 | 0 to 300 px (slider), 0 to 1000 typed | yes |  |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Zoom Punch

`razor.extra_transition.zoom_punch`, Transition

Punch zoom: the outgoing shot rushes in with zoom blur, a flash hits on the cut, and the incoming shot lands from big with a small overshoot. Out reverses it. Very common in sports reels.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | in | in, out | no |  |
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Blur | 100 | 0 to 200 % | yes |  |
| Flash | 40 | 0 to 100 % | yes |  |

#### Spin

`razor.extra_transition.spin`, Transition

The outgoing shot spins away with rotational blur and the next spins in to land straight. 8 to 15 frames; mirrored edges fill the corners.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Rotation | clockwise | clockwise, counterclockwise | no |  |
| Turns | 0.5 | 0.1 to 3 turns | yes | Total turns across the transition. |
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Blur | 100 | 0 to 200 % | yes |  |

#### Light Leak

`razor.extra_transition.light_leak`, Transition

A burst of warm film light washes over the cut and fades off the next shot. Soft and nostalgic; 15 to 30 frames.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Intensity | 100 | 0 to 200 % | yes |  |
| Color A | #ff6b1f | color | yes |  |
| Color B | #ffd173 | color | yes |  |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Flash

`razor.extra_transition.flash`, Transition

Very short dip through white (or a color) that blows out the end of one shot and the start of the next. Use 2 to 6 frames on a hard beat.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Color | #ffffff | color | yes |  |
| Peak | 100 | 0 to 100 % | yes | How fully the middle frame goes to the color. |

#### Shape Wipe

`razor.extra_transition.shape_wipe`, Transition

The next shot opens inside a growing shape: circle, diamond, star or heart, with an optional colored border. Playful reveals and intros.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Shape | circle | circle, diamond, star, heart | no |  |
| Center | 0.5, 0.5 | x, y in frame units | yes |  |
| Rotation | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes |  |
| Softness | 2 | 0 to 60 px (slider), 0 to 400 typed | yes |  |
| Border Width | 0 | 0 to 40 px (slider), 0 to 200 typed | yes |  |
| Border Color | #ffffff | color | yes |  |

#### Doors

`razor.extra_transition.doors`, Transition

The outgoing shot splits down the middle and both halves slide away like doors, revealing the next shot settling in behind.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Split | vertical | vertical, horizontal | no | vertical: halves slide left and right. horizontal: up and down. |
| Ease In and Out | on | on, off | no |  |

#### Ink

`razor.extra_transition.ink`, Transition

The next shot spreads in through an organic ink-like noise matte, blooming out from the center. Artsy and soft; 15 to 30 frames.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Scale | 300 | 0 to 1000 px (slider), 0 to 4000 typed | yes | Size of the ink blobs. |
| Softness | 15 | 0 to 100 % | yes |  |
| Ink Edge | 0 | 0 to 30 px (slider), 0 to 100 typed | yes | Dark rim along the spreading edge; 0 is none. |
| Edge Color | #050508 | color | yes |  |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Slide Bounce

`razor.extra_transition.slide_bounce`, Transition

The next shot slides in fast over the current one with motion blur, overshoots and settles with a springy bounce. Fun, energetic; 10 to 20 frames.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Direction | left | left, right, up, down | no | Where the new shot moves; left means it comes in from the right. |
| Bounce | 50 | 0 to 100 % | yes |  |
| Blur | 100 | 0 to 200 % | yes |  |

#### 3D Flip

`razor.extra_transition.flip`, Transition

2.5D perspective move: Cube turns the frame like the side of a rotating cube; Flip turns it over like a card to show the next shot on the back. Background shows through (black on an empty timeline).

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Style | cube | cube, flip | no |  |
| Direction | left | left, right, up, down | no |  |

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

#### Animated Gradient

`razor.extra_gen.gradient`, Generate

Soft, slowly flowing mesh gradient of four colors, blended perceptually. A modern background for titles, quotes, stats and end cards.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Color A | #1f146b | color | yes |  |
| Color B | #db388c | color | yes |  |
| Color C | #ff9440 | color | yes |  |
| Color D | #1a8cbf | color | yes |  |
| Speed | 100 | 0 to 500 % | yes |  |
| Softness | 100 | 20 to 300 % | yes | Higher blends the colors more evenly. |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Film Grain Overlay

`razor.extra_gen.grain`, Generate

Animated film grain with dust specks, scratches and flicker. Gray mode: put the layer above footage with Overlay or Soft Light blend. Transparent mode: just stack it on top.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Background | gray | gray, transparent | no |  |
| Grain | 50 | 0 to 100 % | yes |  |
| Grain Size | 1.5 | 0 to 6 px (slider), 0 to 50 typed | yes |  |
| Dust and Scratches | 30 | 0 to 100 % | yes |  |
| Flicker | 20 | 0 to 100 % | yes |  |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Bokeh

`razor.extra_gen.bokeh`, Generate

Out-of-focus light circles drifting upward in three depth layers, softly twinkling. Background for titles and intros, or set Background to transparent and screen it over footage.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Color A | #ffb859 | color | yes |  |
| Color B | #ff598c | color | yes |  |
| Background | #080814 | color | yes |  |
| Transparent Background | off | on, off | no |  |
| Size | 90 | 0 to 300 px (slider), 0 to 1000 typed | yes | Diameter of the nearest circles. |
| Density | 50 | 0 to 100 % | yes |  |
| Speed | 100 | 0 to 500 % | yes |  |
| Seed | 0 | 0 to 100000 | no | Change it for a different random pattern; the same seed always renders the same frames. |

#### Grid

`razor.extra_gen.grid`, Generate

Clean line backgrounds: a square grid, parallel lines, a dot grid, or a retro perspective floor (synthwave), all slowly scrolling with optional glow. Behind titles, stats and app screenshots.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Style | grid | grid, lines, dots, perspective | no |  |
| Spacing | 80 | 0 to 400 px (slider), 0 to 2000 typed | yes |  |
| Line Width | 2 | 0 to 20 px (slider), 0 to 100 typed | yes |  |
| Line Color | #4dd9ff | color | yes |  |
| Background | #0a0817 | color | yes |  |
| Glow | 50 | 0 to 200 % | yes |  |
| Angle | 0 | -180 to 180 deg (slider), -36000 to 36000 typed | yes | Rotation of the grid and lines. |
| Scroll Speed | 100 | -500 to 500 % | yes |  |

### Audio effects

#### Gain

`razor.audio.gain`, Audio

Plain gain in dB.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Gain | 0 | -96 to 24 dB | yes |  |

#### Audio Channels

`razor.audio.channels`, Audio

Which source channels the clip plays (Clip > Audio Channels): stereo as recorded, left or right on both sides (one mic per channel), mono (both summed) or swap.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Channels | stereo | stereo, left, right, mono, swap | no | stereo, left, right, mono or swap. |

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

#### Enhance Speech

`razor.audio.enhance_speech`, Audio, needs a pass on the render helper first

Makes dialogue sound clean and close-miked: strips background noise, hum, fans and room tone with DeepFilterNet 3, rendered on the render helper. Strength blends the cleaned voice with the original. Use on talking clips; it is not for music.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Strength | 80 | 0 to 100 % | yes | Mix of cleaned and original audio; 100% is fully cleaned. Keyframable, never re-renders. |

#### Isolate Voice

`razor.audio.isolate_voice`, Audio, needs a pass on the render helper first

Splits the clip into dialogue, music and everything else with AI stem separation on the render helper, then rebalances them. Pull a voice out of music and noise, or turn the voice down to keep only the background.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Voice Level | 0 | -40 to 12 dB (slider), -96 to 12 typed | yes | Gain on the dialogue stem. Keyframable, never re-renders. |
| Background Level | -30 | -60 to 12 dB (slider), -96 to 12 typed | yes | Gain on music and everything else; -96 dB removes it. Keyframable, never re-renders. |
| Quality | fast | fast, best | no | fast: MRX dialogue/music/effects model, about 2.5x faster than real time on the helper. best: HTDemucs vocals for the voice, cleaner, about 3x slower than real time. Re-renders. |

#### Pitch Shift

`razor.audio.pitch_shift`, Audio

Raises or lowers pitch without changing speed (phase vocoder). +12 semitones is an octave up. Keep Preserve Formants on for voice so it still sounds like a person rather than a chipmunk or a giant. Adds about 43 ms of latency, compensated on the timeline.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Semitones | 0 | -24 to 24 st | yes | Pitch change in semitones. 12 is one octave. |
| Fine Tune | 0 | -100 to 100 cents | yes | Fine pitch change; 100 cents is one semitone. |
| Preserve Formants | on | on, off | no | Keep the character of a voice while the pitch moves. Turn off for instruments and sound effects. |
| Mix | 100 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Multiband Compressor

`razor.audio.multiband`, Audio

Three-band compressor with phase-coherent Linkwitz-Riley crossovers: lows, mids and highs are compressed separately, so a booming bass note no longer pumps the voice. With every ratio at 1 and band gains at 0 it is perfectly transparent. Defaults are gentle broadcast glue; for a dense voiceover lower the mid threshold to -30 dB.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Low Crossover | 200 | 60 to 600 Hz (slider), 40 to 1000 typed | yes | Split between the low and mid bands. |
| High Crossover | 3000 | 1500 to 10000 Hz (slider), 1000 to 16000 typed | yes | Split between the mid and high bands. |
| Low Threshold | -24 | -60 to 0 dB | yes | Level where this band starts compressing. |
| Low Ratio | 2 | 1 to 20 :1 | yes | Compression ratio for this band. 1 leaves it alone. |
| Low Gain | 0 | -24 to 24 dB | yes | Level of this band after compression. |
| Mid Threshold | -24 | -60 to 0 dB | yes | Level where this band starts compressing. |
| Mid Ratio | 2 | 1 to 20 :1 | yes | Compression ratio for this band. 1 leaves it alone. |
| Mid Gain | 0 | -24 to 24 dB | yes | Level of this band after compression. |
| High Threshold | -24 | -60 to 0 dB | yes | Level where this band starts compressing. |
| High Ratio | 2 | 1 to 20 :1 | yes | Compression ratio for this band. 1 leaves it alone. |
| High Gain | 0 | -24 to 24 dB | yes | Level of this band after compression. |
| Attack | 15 | 0.1 to 200 ms | yes | How fast each band clamps down. |
| Release | 150 | 5 to 2000 ms | yes | How fast each band lets go. |
| Output | 0 | -24 to 24 dB | yes | Gain after the bands are summed. |
| Mix | 100 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Vocal Enhancer

`razor.audio.vocal_enhancer`, Audio

One-knob voiceover polish: cleans low rumble, trims mud, adds presence, evens the level with gentle compression and tames harsh s sounds. 50% suits most voiceovers; push toward 100% for a thin or distant mic, pull back if it gets edgy.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Amount | 50 | 0 to 100 % | yes | How much enhancement. 0% leaves the voice alone. |
| Voice | low | low, high | no | low for deeper voices (presence around 3 kHz), high for higher voices (presence around 4.5 kHz, de-essing higher). |
| Output | 0 | -12 to 12 dB | yes |  |

#### Loudness Match

`razor.audio.loudness_match`, Audio

Static gain that brings a clip to a loudness target. Razor measures the clip (integrated LUFS) and writes the gain; set Target and run the match again to change it. -16 LUFS for web and podcasts, -14 for music streaming, -23 for broadcast. Ducks the gain if the peak would pass -1 dBTP.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Target | -16 | -36 to -6 LUFS | no | Loudness the clip should reach. |
| Gain | 0 | -48 to 36 dB | yes | Gain applied, written by the loudness analysis. Edit to trim by hand. |
| Measured | -70 | -70 to 0 LUFS | no | Integrated loudness the analysis measured before gain (read only). |
| Peak Ceiling | -1 | -12 to 0 dBTP | no | The analysis will not raise the clip so far that its true peak passes this. |

#### Stereo Width

`razor.audio.stereo_width`, Audio

Widens or narrows the stereo image (mid/side). 100% is unchanged, 0% is mono, up to 200% is extra wide. Bass Mono keeps the low end centered so widening never makes the bass thin on speakers.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Width | 130 | 0 to 200 % | yes | Stereo width. Above 150% can sound phasey; check in mono. |
| Bass Mono Below | 120 | 0 to 500 Hz | yes | Everything below this is made mono. 0 turns it off. |
| Output | 0 | -12 to 12 dB | yes |  |

#### Mono Maker

`razor.audio.mono`, Audio

Turns stereo into mono, or picks one side. Use left or right when a lav mic was recorded on only one channel and the other side is empty or noisy; mix sums both; swap exchanges left and right.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Mode | mix | mix, left, right, swap | no | mix averages both sides; left or right copies that side to both; swap exchanges them. |

#### Chorus

`razor.audio.chorus`, Audio

Thickens a sound by layering slightly detuned, delayed copies, like several players at once. Subtle on voice (mix 20%), lush on guitars and pads.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Rate | 0.8 | 0.05 to 8 Hz | yes | Speed of the detune wobble. |
| Depth | 3 | 0 to 10 ms | yes | How far the delay swings; more is more detuned. |
| Delay | 15 | 5 to 40 ms | yes | Base delay of the copies. |
| Voices | 2 | 1 to 4 | no | Number of delayed copies. |
| Stereo Spread | 100 | 0 to 100 % | yes | Spreads the copies across left and right. |
| Mix | 50 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Flanger

`razor.audio.flanger`, Audio

Jet-plane sweep from a very short delay that moves up and down. Feedback makes it ring more.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Rate | 0.25 | 0.01 to 5 Hz | yes | Sweep speed. |
| Delay | 1 | 0.1 to 10 ms | yes | Shortest delay of the sweep. |
| Depth | 2 | 0 to 10 ms | yes | How far the sweep goes above the delay. |
| Feedback | 50 | -95 to 95 % | yes | Resonance. Negative feedback gives a hollower sound. |
| Mix | 50 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Phaser

`razor.audio.phaser`, Audio

Swirling notches that sweep through the spectrum (allpass stages). Classic on guitars, keys and drums; a slow, light phaser adds motion to pads.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Rate | 0.5 | 0.01 to 8 Hz | yes | Sweep speed. |
| Center | 1000 | 100 to 8000 Hz | yes | Middle of the sweep. |
| Depth | 70 | 0 to 100 % | yes | How wide the sweep is (up to 2 octaves each way). |
| Stages | 4 | 4, 6, 8, 12 | no | More stages give more notches. |
| Feedback | 30 | -95 to 95 % | yes | Makes the notches sharper and more resonant. |
| Mix | 50 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Saturation

`razor.audio.saturation`, Audio

Warmth and grit. tape softly rounds peaks and adds mostly odd harmonics with a gentle top-end roll-off; tube adds even harmonics for a richer tone; hard is aggressive clipping distortion. Output level is compensated so louder does not fool your ears. 2x oversampled to keep aliasing down.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Mode | tape | tape, tube, hard | no |  |
| Drive | 6 | 0 to 36 dB | yes | How hard the signal hits the saturator. |
| Tone | 0 | -100 to 100 | yes | Negative is darker, positive brighter. |
| Output | 0 | -24 to 12 dB | yes |  |
| Mix | 100 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Bitcrusher

`razor.audio.bitcrusher`, Audio

Lo-fi digital grit: fewer bits make it noisy and crunchy, a lower sample rate adds metallic aliasing. 8 bits and 11 kHz is classic retro game sound.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Bits | 8 | 1 to 24 | yes | Bit depth. 16 is CD, 8 is retro, 4 is harsh. |
| Sample Rate | 11025 | 200 to 48000 Hz | yes | Rate the sound is held at. Lower is grittier. |
| Mix | 100 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Telephone / Radio

`razor.audio.telephone`, Audio

Makes a voice sound like it comes through a phone, an old AM radio, a walkie-talkie or a megaphone: band-limited, a little distorted. Great for a voice on the other end of a call.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Style | telephone | telephone, cellphone, am_radio, walkie_talkie, megaphone | no | telephone is 300 to 3400 Hz; cellphone is narrower and grainier; am_radio is warmer; walkie_talkie is narrow and gritty; megaphone is honky and loud. |
| Grit | 30 | 0 to 100 % | yes | Distortion of the speaker and line. |
| Output | 0 | -12 to 12 dB | yes |  |
| Mix | 100 | 0 to 100 % | yes | Blend of processed and original signal. 100% is fully processed. |

#### Low Shelf

`razor.audio.low_shelf`, Audio

Turns everything below the frequency up or down. Cut 2 to 4 dB at 150 Hz to clean boomy voice; boost for warmth.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Frequency | 150 | 20 to 2000 Hz | yes | Corner frequency. |
| Gain | -3 | -24 to 24 dB | yes |  |
| Slope | 0.707 | 0.3 to 2 | yes | 0.707 is smooth; higher adds a bump at the corner. |

#### High Shelf

`razor.audio.high_shelf`, Audio

Turns everything above the frequency up or down. Boost 2 to 3 dB at 8 kHz for air; cut to tame hiss or harshness.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Frequency | 8000 | 1000 to 20000 Hz | yes | Corner frequency. |
| Gain | 3 | -24 to 24 dB | yes |  |
| Slope | 0.707 | 0.3 to 2 | yes | 0.707 is smooth; higher adds a bump at the corner. |

#### Notch

`razor.audio.notch`, Audio

Removes one narrow frequency: a whine, a ringing tone or a single hum line. Find the frequency, keep Q high so nothing else changes.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Frequency | 1000 | 20 to 20000 Hz | yes |  |
| Q | 10 | 0.5 to 100 | yes | Narrowness. 10 is narrow, 30 is surgical. |
| Depth | -60 | -60 to 0 dB | yes | How deep the cut is. -60 dB removes it completely. |

#### Transient Shaper

`razor.audio.transient_shaper`, Audio

Shapes the punch and tail of sounds without a threshold. Raise attack to make drums and plucks snap; lower it to soften clicks. Lower sustain to dry up room reverb on a voice or tighten drums; raise it for more body.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Attack | 0 | -100 to 100 % | yes | Boost (positive) or soften (negative) the start of each sound. |
| Sustain | 0 | -100 to 100 % | yes | Boost (positive) or cut (negative) the tail of each sound. |
| Output | 0 | -12 to 12 dB | yes |  |

#### Room Tone Fill

`razor.audio.room_tone`, Audio

Generates background noise matched to a recording's room tone, to fill gaps after cutting out ums or silence so the background does not drop out. Razor analyzes a stretch of the clip with only room noise and writes the profile. fill adds tone only where the clip is quiet; add mixes it in throughout; replace outputs only the tone.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Profile | (empty) | text | no | Spectrum of the room tone, written by the room tone analysis (32 band levels in dB). Empty makes no sound. |
| Mode | fill | fill, add, replace | no |  |
| Level | 0 | -24 to 12 dB | yes | Level relative to the analyzed room tone. |
| Fill Below | -50 | -80 to -20 dB | yes | In fill mode, tone fades in when the clip is quieter than this. |

#### Sidechain Ducker

`razor.audio.sidechain_duck`, Audio

Live ducking: turns this track down while another track (the source, usually the voice) is playing, and brings it back up in the pauses. Put it on the music track and set Source to the voice track's id. Unlike auto-duck it writes no keyframes and follows edits instantly.

| Setting | Default | Range | Keyframes | What it does |
|---|---|---|---|---|
| Source Track | (empty) | text | no | Id of the track whose level drives the ducking (a number, e.g. 3). Empty does nothing. |
| Threshold | -35 | -70 to 0 dB | yes | Source level where ducking starts. |
| Depth | -12 | -40 to 0 dB | yes | How far this track goes down while the source plays. -12 dB is typical for music under voice. |
| Attack | 30 | 1 to 500 ms | yes | How fast it ducks. |
| Hold | 200 | 0 to 2000 ms | yes | How long it stays down after the source drops, so it does not pump between words. |
| Release | 400 | 10 to 5000 ms | yes | How fast it comes back up. |

<!-- END GENERATED -->
