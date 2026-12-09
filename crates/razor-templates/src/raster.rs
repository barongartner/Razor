//! A small CPU rasterizer for template thumbnails, standing in for the GPU compositor
//! (`razor-render`). It draws a `FrameGraph` the way the compositor does: titles laid out by
//! cosmic-text with the box, shadow and outside stroke, shapes as anti-aliased distance fields,
//! solid generators, images, the intrinsic transform (fit, position, scale, rotation, anchor,
//! crop) and opacity, and a gaussian blur for adjustment layers. Good enough to judge a design
//! at phone size; not a reference renderer.

use crate::fonts;
use cosmic_text::{FontSystem, SwashCache};
use razor_core::*;
use std::collections::HashMap;

/// Premultiplied RGBA, 0..1, sRGB values (blended the way the compositor blends).
#[derive(Clone)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 4]>,
}

impl Img {
    pub fn new(w: usize, h: usize) -> Img {
        Img { w, h, px: vec![[0.0; 4]; w * h] }
    }
    pub fn solid(w: usize, h: usize, c: Rgba) -> Img {
        let p = premul(c, 1.0);
        Img { w, h, px: vec![p; w * h] }
    }
    #[inline]
    pub fn over(&mut self, x: usize, y: usize, c: [f32; 4]) {
        let d = &mut self.px[y * self.w + x];
        let k = 1.0 - c[3];
        for i in 0..4 {
            d[i] = c[i] + d[i] * k;
        }
    }
    /// Bilinear sample at pixel coordinates (centers at +0.5); transparent outside.
    pub fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        let fx = x - 0.5;
        let fy = y - 0.5;
        let x0 = fx.floor();
        let y0 = fy.floor();
        let (tx, ty) = ((fx - x0) as f32, (fy - y0) as f32);
        let get = |xi: i64, yi: i64| -> [f32; 4] {
            if xi < 0 || yi < 0 || xi >= self.w as i64 || yi >= self.h as i64 {
                [0.0; 4]
            } else {
                self.px[yi as usize * self.w + xi as usize]
            }
        };
        let (xi, yi) = (x0 as i64, y0 as i64);
        let (a, b, c, d) = (get(xi, yi), get(xi + 1, yi), get(xi, yi + 1), get(xi + 1, yi + 1));
        let mut o = [0.0; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bot = c[i] + (d[i] - c[i]) * tx;
            o[i] = top + (bot - top) * ty;
        }
        o
    }
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            let un = |v: f32| if a > 0.0 { (v / a).clamp(0.0, 1.0) } else { 0.0 };
            for v in [un(p[0]), un(p[1]), un(p[2]), a] {
                out.push((v * 255.0).round() as u8);
            }
        }
        out
    }
    pub fn save_png(&self, path: &std::path::Path) -> std::io::Result<()> {
        let f = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut e = png::Encoder::new(f, self.w as u32, self.h as u32);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::High);
        let mut w = e.write_header().map_err(std::io::Error::other)?;
        w.write_image_data(&self.to_rgba8()).map_err(std::io::Error::other)?;
        Ok(())
    }
    pub fn load_png(path: &str) -> Option<Img> {
        let f = std::io::BufReader::new(std::fs::File::open(path).ok()?);
        let mut d = png::Decoder::new(f);
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().ok()?;
        let mut buf = vec![0u8; r.output_buffer_size()?];
        let info = r.next_frame(&mut buf).ok()?;
        let (ct, _) = r.output_color_type();
        let ch = match ct {
            png::ColorType::Rgba => 4,
            png::ColorType::Rgb => 3,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Grayscale => 1,
            _ => return None,
        };
        let (w, h) = (info.width as usize, info.height as usize);
        let mut img = Img::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let s = &buf[y * info.line_size + x * ch..];
                let f = |v: u8| v as f32 / 255.0;
                let (r, g, b, a) = match ch {
                    4 => (f(s[0]), f(s[1]), f(s[2]), f(s[3])),
                    3 => (f(s[0]), f(s[1]), f(s[2]), 1.0),
                    2 => (f(s[0]), f(s[0]), f(s[0]), f(s[1])),
                    _ => (f(s[0]), f(s[0]), f(s[0]), 1.0),
                };
                img.px[y * w + x] = [r * a, g * a, b * a, a];
            }
        }
        Some(img)
    }
    /// Box blur three times (close to a gaussian of `sigma` pixels).
    pub fn blur(&mut self, sigma: f64) {
        if sigma < 0.3 {
            return;
        }
        let r = ((sigma * sigma * 12.0 / 3.0 + 1.0).sqrt() / 2.0).round().max(1.0) as usize;
        for _ in 0..3 {
            self.box_pass(r, true);
            self.box_pass(r, false);
        }
    }
    fn box_pass(&mut self, r: usize, horizontal: bool) {
        let (n, m) = if horizontal { (self.h, self.w) } else { (self.w, self.h) };
        let idx = |i: usize, j: usize| if horizontal { i * self.w + j } else { j * self.w + i };
        let mut line = vec![[0.0f32; 4]; m];
        let k = 1.0 / (2 * r + 1) as f32;
        for i in 0..n {
            let mut acc = [0.0f32; 4];
            let get = |j: i64, px: &Vec<[f32; 4]>| px[idx(i, j.clamp(0, m as i64 - 1) as usize)];
            for j in -(r as i64)..=(r as i64) {
                let v = get(j, &self.px);
                for c in 0..4 {
                    acc[c] += v[c];
                }
            }
            for j in 0..m {
                for c in 0..4 {
                    line[j][c] = acc[c] * k;
                }
                let add = get(j as i64 + r as i64 + 1, &self.px);
                let sub = get(j as i64 - r as i64, &self.px);
                for c in 0..4 {
                    acc[c] += add[c] - sub[c];
                }
            }
            for j in 0..m {
                self.px[idx(i, j)] = line[j];
            }
        }
    }
    /// Scale down with area averaging (for thumbnails).
    pub fn downscale(&self, w: usize, h: usize) -> Img {
        let mut out = Img::new(w, h);
        let sx = self.w as f64 / w as f64;
        let sy = self.h as f64 / h as f64;
        for y in 0..h {
            for x in 0..w {
                let (x0, x1) = ((x as f64 * sx) as usize, (((x + 1) as f64 * sx).ceil() as usize).min(self.w));
                let (y0, y1) = ((y as f64 * sy) as usize, (((y + 1) as f64 * sy).ceil() as usize).min(self.h));
                let mut acc = [0.0f32; 4];
                let mut n: f32 = 0.0;
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let p = self.px[yy * self.w + xx];
                        for c in 0..4 {
                            acc[c] += p[c];
                        }
                        n += 1.0;
                    }
                }
                out.px[y * w + x] = acc.map(|v| v / n.max(1.0));
            }
        }
        out
    }
    /// Paste `src` at (x, y).
    pub fn blit(&mut self, src: &Img, x: usize, y: usize) {
        for sy in 0..src.h {
            for sx in 0..src.w {
                let (dx, dy) = (x + sx, y + sy);
                if dx < self.w && dy < self.h {
                    self.over(dx, dy, src.px[sy * src.w + sx]);
                }
            }
        }
    }
}

pub fn premul(c: Rgba, k: f32) -> [f32; 4] {
    let a = (c.a * k).clamp(0.0, 1.0);
    [c.r * a, c.g * a, c.b * a, a]
}

/// The intrinsic transform, as the compositor reads it.
#[derive(Copy, Clone, Debug)]
struct Xf {
    fit: &'static str,
    position: [f64; 2],
    scale: [f64; 2],
    rotation: f64,
    anchor: [f64; 2],
    crop: [f64; 4],
    flip: [bool; 2],
}

impl Xf {
    fn of(e: Option<&ResolvedEffect>) -> Xf {
        let Some(e) = e else {
            return Xf { fit: "fit", position: [0.5, 0.5], scale: [1.0, 1.0], rotation: 0.0, anchor: [0.5, 0.5], crop: [0.0; 4], flip: [false; 2] };
        };
        let g = |n: &str, d: f64| e.params.get(n).and_then(|v| v.as_f64()).unwrap_or(d);
        let v2 = |n: &str, d: [f64; 2]| e.params.get(n).map(|v| v.as_vec2()).unwrap_or(d);
        let s = g("scale", 100.0) / 100.0;
        Xf {
            fit: match e.s("fit") {
                "fill" => "fill",
                "stretch" => "stretch",
                "none" => "none",
                _ => "fit",
            },
            position: v2("position", [0.5, 0.5]),
            scale: [s * g("scale_x", 100.0) / 100.0, s * g("scale_y", 100.0) / 100.0],
            rotation: g("rotation", 0.0),
            anchor: v2("anchor", [0.5, 0.5]),
            crop: ["crop_left", "crop_top", "crop_right", "crop_bottom"].map(|n| (g(n, 0.0) / 100.0).clamp(0.0, 1.0)),
            flip: [e.b("flip_h"), e.b("flip_v")],
        }
    }
}

/// Item frame size in output pixels (`fit` for media; titles and shapes use the canvas).
fn fit_size(fit: &str, src: [f64; 2], canvas: [f64; 2], px: f64) -> [f64; 2] {
    let (sw, sh) = (src[0].max(1e-9), src[1].max(1e-9));
    match fit {
        "fill" => {
            let k = (canvas[0] / sw).max(canvas[1] / sh);
            [sw * k, sh * k]
        }
        "stretch" => canvas,
        "none" => [sw * px, sh * px],
        _ => {
            let k = (canvas[0] / sw).min(canvas[1] / sh);
            [sw * k, sh * k]
        }
    }
}

/// Text layers drawn so far, keyed by content, so a still frame doesn't lay text out twice.
pub struct Raster {
    fs: FontSystem,
    swash: SwashCache,
    images: HashMap<String, Option<Img>>,
}

impl Default for Raster {
    fn default() -> Self {
        Raster::new()
    }
}

impl Raster {
    pub fn new() -> Raster {
        Raster { fs: fonts::font_system(), swash: SwashCache::new(), images: HashMap::new() }
    }

    pub fn font_system(&mut self) -> &mut FontSystem {
        &mut self.fs
    }

    /// Draw a frame graph over `backdrop` (which sets the output size).
    pub fn render(&mut self, p: &Project, g: &FrameGraph, backdrop: &Img) -> Img {
        let mut out = backdrop.clone();
        let canvas = [out.w as f64, out.h as f64];
        let px = canvas[0] / g.width.max(1) as f64;
        for layer in &g.layers {
            self.layer(p, layer, &mut out, canvas, px);
        }
        out
    }

    fn layer(&mut self, p: &Project, layer: &Layer, out: &mut Img, canvas: [f64; 2], px: f64) {
        let xf = Xf::of(layer.effect("razor.transform"));
        let (opacity, blend) = match layer.effect("razor.opacity") {
            Some(e) => ((e.f("opacity") / 100.0) as f32, e.s("blend").to_string()),
            None => (1.0, "normal".to_string()),
        };
        let unit = canvas[0].min(canvas[1]) / 1080.0;
        let (w, h) = (out.w, out.h);
        match &layer.source {
            LayerSource::Media { media, .. } => {
                let Some(m) = p.media(*media) else { return };
                let path = m.path.clone();
                let img = self.images.entry(path.clone()).or_insert_with(|| Img::load_png(&path));
                let Some(img) = img.as_ref() else { return };
                let frame = fit_size(xf.fit, [img.w as f64, img.h as f64], canvas, px);
                composite(out, img, frame, &xf, opacity, &blend);
            }
            LayerSource::Title { title, local, duration } => {
                let a = title_anim(title, *local, *duration);
                if a.opacity <= 0.0 {
                    return;
                }
                let mut src = Img::new(w, h);
                self.draw_title(&mut src, title, &a, canvas, unit);
                composite(out, &src, canvas, &xf, opacity * a.opacity as f32, &blend);
            }
            LayerSource::Shape { shape } => {
                let mut src = Img::new(w, h);
                draw_shape(&mut src, shape, canvas, unit);
                composite(out, &src, canvas, &xf, opacity, &blend);
            }
            LayerSource::Generator { effect } => {
                if effect.kind == "razor.gen.solid" {
                    let src = Img::solid(w, h, effect.color("color"));
                    composite(out, &src, canvas, &xf, opacity, &blend);
                }
            }
            LayerSource::Adjustment => {
                let mut fx = out.clone();
                for e in &layer.effects {
                    if e.kind == "razor.blur.gaussian" {
                        fx.blur(e.f("radius") * unit / 2.0);
                    }
                }
                composite_replace(out, &fx, canvas, &xf, opacity);
            }
            _ => {}
        }
    }

    fn draw_title(&mut self, dst: &mut Img, title: &Title, a: &Anim, canvas: [f64; 2], unit: f64) {
        let s = &title.style;
        let wrap = if title.max_width > 0.0 { Some(title.max_width * canvas[0]) } else { None };
        let text_for_reveal = if s.uppercase { title.text.to_uppercase() } else { title.text.clone() };
        let reveal = reveal_spans(&text_for_reveal, a.reveal);
        let (buffer, _) = fonts::layout(&mut self.fs, &title.text, s, unit, wrap, &reveal);
        let Some(b) = fonts::block_bounds(&buffer) else { return };
        let (bw, bh) = ((b[2] - b[0]) as f64, (b[3] - b[1]) as f64);
        let stroke = s.stroke.map(|(c, w)| (c, (w * unit).max(0.0))).filter(|x| x.1 > 0.0);
        let shadow = s.shadow.as_ref().map(|sh| (sh.color, [sh.offset[0] * unit, sh.offset[1] * unit], sh.blur * unit / 2.0));
        let pad = s.background.map(|(_, p)| p * unit).unwrap_or(0.0);
        let sh_ext = shadow.map(|(_, o, sg)| o[0].abs().max(o[1].abs()) + 3.0 * sg).unwrap_or(0.0) + stroke.map(|x| x.1).unwrap_or(0.0);
        let m = (stroke.map(|x| x.1).unwrap_or(0.0).max(pad).max(sh_ext) + 3.0).ceil();
        let lw = (bw + 2.0 * m).ceil() as usize;
        let lh = (bh + 2.0 * m).ceil() as usize;
        // Glyph coverage with the reveal alpha (kept apart from the fill color, so outline-only
        // text with a see-through fill still gets its stroke).
        let mut cover = vec![0.0f32; lw * lh];
        let ox = m as f32 - b[0];
        let oy = m as f32 - b[1];
        for run in buffer.layout_runs() {
            for gl in run.glyphs {
                let alpha = gl.color_opt.map(|c| c.a() as f32 / 255.0).unwrap_or(1.0);
                if alpha <= 0.0 {
                    continue;
                }
                let pg = gl.physical((ox, run.line_y + oy), 1.0);
                let base = cosmic_text::Color::rgba(255, 255, 255, 255);
                self.swash.with_pixels(&mut self.fs, pg.cache_key, base, |x, y, c| {
                    let (xx, yy) = (pg.x + x, pg.y + y);
                    if xx >= 0 && yy >= 0 && (xx as usize) < lw && (yy as usize) < lh {
                        let cov = c.a() as f32 / 255.0 * alpha;
                        let d = &mut cover[yy as usize * lw + xx as usize];
                        *d = *d + cov * (1.0 - *d);
                    }
                });
            }
        }
        let mut layer = Img::new(lw, lh);
        if let Some((bg, _)) = s.background {
            let c = premul(bg, 1.0);
            let (x0, y0) = ((m - pad).max(0.0) as usize, (m - pad).max(0.0) as usize);
            let (x1, y1) = (((m + bw + pad).ceil() as usize).min(lw), ((m + bh + pad).ceil() as usize).min(lh));
            for y in y0..y1 {
                for x in x0..x1 {
                    layer.over(x, y, c);
                }
            }
        }
        let col = premul(s.color, 1.0);
        let stroke_a: Option<Vec<f32>> = stroke.map(|(_, sw)| {
            let d = distance_outside(&cover, lw, lh);
            cover.iter().zip(&d).map(|(c, dist)| (sw as f32 + 0.5 - dist).clamp(0.0, 1.0).max(*c)).collect()
        });
        if let Some((sc, off, sigma)) = shadow {
            let shape: &Vec<f32> = stroke_a.as_ref().unwrap_or(&cover);
            let mut sh = Img::new(lw, lh);
            let c = premul(sc, 1.0);
            for y in 0..lh {
                for x in 0..lw {
                    let sx = x as f64 - off[0];
                    let sy = y as f64 - off[1];
                    if sx >= 0.0 && sy >= 0.0 && (sx as usize) < lw && (sy as usize) < lh {
                        let a = shape[sy as usize * lw + sx as usize];
                        sh.px[y * lw + x] = c.map(|v| v * a);
                    }
                }
            }
            sh.blur(sigma);
            for i in 0..sh.px.len() {
                let v = sh.px[i];
                layer.over(i % lw, i / lw, v);
            }
        }
        if let (Some((sc, _)), Some(sa)) = (stroke, &stroke_a) {
            let c = premul(sc, 1.0);
            for i in 0..sa.len() {
                if sa[i] > 0.0 {
                    layer.over(i % lw, i / lw, c.map(|v| v * sa[i]));
                }
            }
        }
        if col[3] > 0.0 {
            for (i, c) in cover.iter().enumerate() {
                if *c > 0.0 {
                    layer.over(i % lw, i / lw, col.map(|v| v * c));
                }
            }
        }
        // Place the block centered on the position, then the title animation's move and scale.
        let cx = title.position[0] * canvas[0] + a.offset[0] * unit;
        let cy = title.position[1] * canvas[1] + a.offset[1] * unit;
        let sc = a.scale.max(1e-3);
        let left = cx - (bw / 2.0 + m) * sc;
        let top = cy - (bh / 2.0 + m) * sc;
        let x0 = left.floor().max(0.0) as usize;
        let y0 = top.floor().max(0.0) as usize;
        let x1 = ((left + lw as f64 * sc).ceil().max(0.0) as usize).min(dst.w);
        let y1 = ((top + lh as f64 * sc).ceil().max(0.0) as usize).min(dst.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let v = layer.sample((x as f64 + 0.5 - left) / sc, (y as f64 + 0.5 - top) / sc);
                if v[3] > 0.0 {
                    dst.over(x, y, v);
                }
            }
        }
    }
}

/// Distance (pixels) from each pixel to the nearest pixel at least half covered.
fn distance_outside(cover: &[f32], w: usize, h: usize) -> Vec<f32> {
    const INF: f64 = 1e12;
    let mut f: Vec<f64> = cover.iter().map(|c| if *c >= 0.5 { 0.0 } else { INF }).collect();
    // Felzenszwalb and Huttenlocher, rows then columns.
    let mut buf_f = vec![0.0; w.max(h)];
    let mut d = vec![0.0; w.max(h)];
    let mut v = vec![0usize; w.max(h)];
    let mut z = vec![0.0; w.max(h) + 1];
    let mut edt = |line: &mut [f64], n: usize| {
        buf_f[..n].copy_from_slice(&line[..n]);
        let fl = &buf_f;
        let mut k = 0usize;
        v[0] = 0;
        z[0] = -INF;
        z[1] = INF;
        for q in 1..n {
            loop {
                let p = v[k];
                let s = ((fl[q] + (q * q) as f64) - (fl[p] + (p * p) as f64)) / (2.0 * q as f64 - 2.0 * p as f64);
                if s <= z[k] && k > 0 {
                    k -= 1;
                    continue;
                }
                if s <= z[k] {
                    // k == 0: replace.
                    v[0] = q;
                    z[0] = -INF;
                    z[1] = INF;
                    break;
                }
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = INF;
                break;
            }
        }
        k = 0;
        for q in 0..n {
            while z[k + 1] < q as f64 {
                k += 1;
            }
            let p = v[k];
            d[q] = (q as f64 - p as f64).powi(2) + fl[p];
        }
        line[..n].copy_from_slice(&d[..n]);
    };
    let mut row = vec![0.0; w];
    for y in 0..h {
        row.copy_from_slice(&f[y * w..(y + 1) * w]);
        edt(&mut row, w);
        f[y * w..(y + 1) * w].copy_from_slice(&row);
    }
    let mut col = vec![0.0; h];
    for x in 0..w {
        for y in 0..h {
            col[y] = f[y * w + x];
        }
        edt(&mut col, h);
        for y in 0..h {
            f[y * w + x] = col[y];
        }
    }
    f.iter().map(|v| v.sqrt() as f32).collect()
}

/// Inverse of the compositor's item placement: output pixel to item (u, v).
fn inverse(xf: &Xf, frame: [f64; 2], canvas: [f64; 2]) -> Option<impl Fn(f64, f64) -> (f64, f64)> {
    let th = xf.rotation.to_radians();
    let (s, c) = th.sin_cos();
    let sx = frame[0] * xf.scale[0];
    let sy = frame[1] * xf.scale[1];
    let (a, b, cc, d) = (c * sx, -s * sy, s * sx, c * sy);
    let px = xf.position[0] * canvas[0];
    let py = xf.position[1] * canvas[1];
    let e = px - (a * xf.anchor[0] + b * xf.anchor[1]);
    let f = py - (cc * xf.anchor[0] + d * xf.anchor[1]);
    let det = a * d - b * cc;
    if det.abs() < 1e-9 {
        return None;
    }
    Some(move |x: f64, y: f64| {
        let (x, y) = (x - e, y - f);
        ((d * x - b * y) / det, (-cc * x + a * y) / det)
    })
}

/// Draw `src` (an image of the item frame) onto `out` through the transform.
fn composite(out: &mut Img, src: &Img, frame: [f64; 2], xf: &Xf, opacity: f32, blend: &str) {
    if opacity <= 0.0 {
        return;
    }
    let canvas = [out.w as f64, out.h as f64];
    let Some(inv) = inverse(xf, frame, canvas) else { return };
    let [l, t, r, b] = xf.crop;
    for y in 0..out.h {
        for x in 0..out.w {
            let (mut u, mut v) = inv(x as f64 + 0.5, y as f64 + 0.5);
            if u < l || v < t || u > 1.0 - r || v > 1.0 - b {
                continue;
            }
            if xf.flip[0] {
                u = 1.0 - u;
            }
            if xf.flip[1] {
                v = 1.0 - v;
            }
            let s = src.sample(u * src.w as f64, v * src.h as f64);
            if s[3] <= 0.0 {
                continue;
            }
            let s = s.map(|c| c * opacity);
            let d = out.px[y * out.w + x];
            let mixed = match blend {
                "multiply" => [s[0] * d[0] + s[0] * (1.0 - d[3]) + d[0] * (1.0 - s[3]), s[1] * d[1] + s[1] * (1.0 - d[3]) + d[1] * (1.0 - s[3]), s[2] * d[2] + s[2] * (1.0 - d[3]) + d[2] * (1.0 - s[3]), s[3] + d[3] * (1.0 - s[3])],
                "screen" => [s[0] + d[0] - s[0] * d[0], s[1] + d[1] - s[1] * d[1], s[2] + d[2] - s[2] * d[2], s[3] + d[3] - s[3] * d[3]],
                "add" => [(s[0] + d[0]).min(1.0), (s[1] + d[1]).min(1.0), (s[2] + d[2]).min(1.0), (s[3] + d[3]).min(1.0)],
                _ => {
                    let k = 1.0 - s[3];
                    [s[0] + d[0] * k, s[1] + d[1] * k, s[2] + d[2] * k, s[3] + d[3] * k]
                }
            };
            out.px[y * out.w + x] = mixed;
        }
    }
}

/// Adjustment layers: mix the processed frame over the original inside the item's crop.
fn composite_replace(out: &mut Img, fx: &Img, canvas: [f64; 2], xf: &Xf, opacity: f32) {
    let Some(inv) = inverse(xf, canvas, canvas) else { return };
    let [l, t, r, b] = xf.crop;
    for y in 0..out.h {
        for x in 0..out.w {
            let (u, v) = inv(x as f64 + 0.5, y as f64 + 0.5);
            if u < l || v < t || u > 1.0 - r || v > 1.0 - b {
                continue;
            }
            let i = y * out.w + x;
            let (o, f) = (out.px[i], fx.px[i]);
            for c in 0..4 {
                out.px[i][c] = o[c] + (f[c] - o[c]) * opacity;
            }
        }
    }
}

/// Shapes the way the compositor's shape shader draws them: anti-aliased fill, stroke centered
/// on the outline, lines 4 px at 1080 when they have no stroke.
fn draw_shape(dst: &mut Img, s: &Shape, canvas: [f64; 2], unit: f64) {
    let [x, y, w, h] = s.rect;
    let (ax, ay, bx, by) = (x * canvas[0], y * canvas[1], (x + w) * canvas[0], (y + h) * canvas[1]);
    let line = matches!(s.kind, ShapeKind::Line);
    let (stroke_c, sw) = match (s.stroke, line) {
        (Some((c, w)), _) => (c, (w * unit).max(0.0)),
        (None, true) => (s.fill.unwrap_or(Rgba::WHITE), 4.0 * unit),
        (None, false) => (Rgba::TRANSPARENT, 0.0),
    };
    let fill = if line { Rgba::TRANSPARENT } else { s.fill.unwrap_or(Rgba::TRANSPARENT) };
    let margin = sw / 2.0 + 2.0;
    let x0 = (ax.min(bx) - margin).floor().max(0.0) as usize;
    let y0 = (ay.min(by) - margin).floor().max(0.0) as usize;
    let x1 = ((ax.max(bx) + margin).ceil().max(0.0) as usize).min(dst.w);
    let y1 = ((ay.max(by) + margin).ceil().max(0.0) as usize).min(dst.h);
    let c = [(ax + bx) / 2.0, (ay + by) / 2.0];
    let half = [(bx - ax).abs() / 2.0, (by - ay).abs() / 2.0];
    let fc = premul(fill, 1.0);
    let sc = premul(stroke_c, 1.0);
    for py in y0..y1 {
        for px in x0..x1 {
            let p = [px as f64 + 0.5, py as f64 + 0.5];
            let d = match s.kind {
                ShapeKind::Rect { corner_radius } => {
                    let r = (corner_radius * unit).min(half[0]).min(half[1]).max(0.0);
                    let q = [(p[0] - c[0]).abs() - (half[0] - r), (p[1] - c[1]).abs() - (half[1] - r)];
                    let out = (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt();
                    out + q[0].max(q[1]).min(0.0) - r
                }
                ShapeKind::Ellipse => {
                    let (rx, ry) = (half[0].max(1e-6), half[1].max(1e-6));
                    let (dx, dy) = (p[0] - c[0], p[1] - c[1]);
                    let k0 = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
                    let k1 = ((dx / (rx * rx)).powi(2) + (dy / (ry * ry)).powi(2)).sqrt();
                    if k1 > 0.0 { k0 * (k0 - 1.0) / k1 } else { -rx.min(ry) }
                }
                ShapeKind::Line => {
                    let (vx, vy) = (bx - ax, by - ay);
                    let len2 = (vx * vx + vy * vy).max(1e-9);
                    let t = (((p[0] - ax) * vx + (p[1] - ay) * vy) / len2).clamp(0.0, 1.0);
                    let (qx, qy) = (ax + vx * t - p[0], ay + vy * t - p[1]);
                    (qx * qx + qy * qy).sqrt() - sw / 2.0
                }
            };
            if line {
                let a = (0.5 - d).clamp(0.0, 1.0) as f32;
                if a > 0.0 {
                    dst.over(px, py, sc.map(|v| v * a));
                }
                continue;
            }
            let fa = (0.5 - d).clamp(0.0, 1.0) as f32;
            if fa > 0.0 && fc[3] > 0.0 {
                dst.over(px, py, fc.map(|v| v * fa));
            }
            if sw > 0.0 {
                let sa = (sw / 2.0 + 0.5 - d.abs()).clamp(0.0, 1.0) as f32;
                if sa > 0.0 {
                    dst.over(px, py, sc.map(|v| v * sa));
                }
            }
        }
    }
}

// Title animation, matching the compositor's text module.

#[derive(Copy, Clone, Debug)]
pub enum RevealKind {
    All,
    Chars(usize),
    Words { p: f32, out: bool },
}

#[derive(Copy, Clone, Debug)]
pub struct Anim {
    pub opacity: f64,
    pub offset: [f64; 2],
    pub scale: f64,
    pub reveal: RevealKind,
}

const SLIDE_PX: f64 = 140.0;

fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn ease_out_back(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.70158;
    1.0 + (c1 + 1.0) * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

fn apply_anim(a: &mut Anim, kind: TextAnim, p: f64, out: bool, chars: usize) {
    if p >= 1.0 {
        return;
    }
    let e = ease_out_cubic(p);
    let away = 1.0 - e;
    let dir = if out { -1.0 } else { 1.0 };
    match kind {
        TextAnim::None => {}
        TextAnim::Fade => a.opacity *= e,
        TextAnim::SlideUp => {
            a.offset[1] += dir * away * SLIDE_PX;
            a.opacity *= e;
        }
        TextAnim::SlideDown => {
            a.offset[1] -= dir * away * SLIDE_PX;
            a.opacity *= e;
        }
        TextAnim::SlideLeft => {
            a.offset[0] += dir * away * SLIDE_PX;
            a.opacity *= e;
        }
        TextAnim::SlideRight => {
            a.offset[0] -= dir * away * SLIDE_PX;
            a.opacity *= e;
        }
        TextAnim::Pop => {
            if out {
                a.scale *= 0.7 + 0.3 * e;
                a.opacity *= e;
            } else {
                a.scale *= 0.5 + 0.5 * ease_out_back(p);
                a.opacity *= (p / 0.4).clamp(0.0, 1.0);
            }
        }
        TextAnim::Typewriter => {
            let n = (p * chars as f64).ceil() as usize;
            a.reveal = match a.reveal {
                RevealKind::Chars(m) => RevealKind::Chars(m.min(n)),
                _ => RevealKind::Chars(n),
            };
        }
        TextAnim::WordByWord => a.reveal = RevealKind::Words { p: p as f32, out },
    }
}

pub fn title_anim(t: &Title, local: Time, duration: Time) -> Anim {
    let mut a = Anim { opacity: 1.0, offset: [0.0, 0.0], scale: 1.0, reveal: RevealKind::All };
    let ad = t.anim_duration.secs().max(1e-6);
    let chars = t.text.chars().filter(|c| !c.is_whitespace()).count();
    apply_anim(&mut a, t.anim_in, (local.secs() / ad).clamp(0.0, 1.0), false, chars);
    apply_anim(&mut a, t.anim_out, ((duration - local).secs() / ad).clamp(0.0, 1.0), true, chars);
    a
}

fn reveal_spans(text: &str, r: RevealKind) -> fonts::Reveal {
    match r {
        RevealKind::All => Vec::new(),
        RevealKind::Chars(n) => {
            let mut seen = 0;
            let mut cut = text.len();
            for (i, c) in text.char_indices() {
                if !c.is_whitespace() {
                    if seen == n {
                        cut = i;
                        break;
                    }
                    seen += 1;
                }
            }
            if cut >= text.len() { Vec::new() } else { vec![(cut..text.len(), 0.0)] }
        }
        RevealKind::Words { p, out } => {
            let mut words = Vec::new();
            let mut start = None;
            for (i, c) in text.char_indices() {
                if c.is_whitespace() {
                    if let Some(b) = start.take() {
                        words.push(b..i);
                    }
                } else if start.is_none() {
                    start = Some(i);
                }
            }
            if let Some(b) = start {
                words.push(b..text.len());
            }
            let n = words.len();
            words
                .into_iter()
                .enumerate()
                .map(|(i, r)| {
                    let k = p * n as f32;
                    let a = if out { (k - (n - 1 - i) as f32).clamp(0.0, 1.0) } else { (k - i as f32).clamp(0.0, 1.0) };
                    (r, a)
                })
                .collect()
        }
    }
}
