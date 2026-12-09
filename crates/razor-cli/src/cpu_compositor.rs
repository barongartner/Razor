//! The CPU compositor: draws a resolved `FrameGraph` on the CPU, frame by frame, with media
//! decoded by razor-media. It stands in for razor-render's GPU compositor until that lands, so
//! exports, `render-frame` (the AI `look` tool, thumbnails) and verification work on the helper
//! today. Simple and correct rather than fast.
//!
//! What it draws:
//! - the sequence background,
//! - media clips (video and stills, any rotation razor-media reports) and nested sequences,
//! - Color Mattes (`razor.gen.solid`),
//! - the intrinsic transform: fit (`fit`, `fill`, `stretch`, `none`), position, scale,
//!   scale width/height, rotation, anchor, crop and flips,
//! - the intrinsic opacity with the normal blend mode,
//! - cross dissolves, dips to black and dips to white.
//!
//! Anything else in a frame (titles, shapes, other generators, adjustment layers, effects,
//! masks, other blend modes, frame blending, other transitions, burned-in captions) is refused
//! up front by [`unsupported`] with a list of what it can't draw. It never draws a frame that
//! knowingly differs from what the timeline says.
//!
//! # Math
//!
//! Pixels are premultiplied RGBA in `f32`, display-referred (Rec.709 / sRGB gamma, the values
//! the viewer shows), blended in that gamma space like Premiere does by default. A layer's
//! source (media display size, the nested sequence's size, or the sequence size for a matte)
//! is sized to the sequence frame by `fit` (fit letterboxes, fill crops to cover, stretch
//! distorts, none keeps 1 source pixel = 1 sequence pixel), then scaled by `scale` times
//! `scale_x` / `scale_y` (percent), rotated clockwise by `rotation` degrees about `anchor`
//! (normalized inside the source), and placed with the anchor at `position` (normalized in the
//! frame). Crop is a percentage of each source edge, measured on the picture as shown (after
//! flips). Flips mirror the source about its center.
//!
//! Media frames are converted to RGBA by swscale at the size they are drawn (so downscales use
//! a proper bicubic filter, not bilinear point sampling), turned upright, then drawn with an
//! exact pixel copy when the layer isn't rotated, or bilinear sampling when it is. HDR and wide
//! gamut clips (iPhone HDR video is HLG BT.2020) are brought to SDR Rec.709 with
//! razor-colorspace's conversion for the clip (`conversion_for_clip`: the sequence's tone
//! mapper and reference white, the clip's override), applied through its 33-point 3D LUT
//! (`lut::lattice` and `lut::sample`, what ffmpeg jobs use), so this path matches the GPU
//! upload shader that runs `razor_colorspace::wgsl::SNIPPET`.
//!
//! # Next to razor-render
//!
//! razor-render's GPU compositor (`gpu_compositor::GpuFrameRenderer`) is the fast path for
//! exports and stills. This one stays as the reference to compare it with, the fallback when
//! the GPU can't be opened, and `render-frame --renderer cpu`.

use crate::media_frames::{MediaDecoders, scope_key};
use anyhow::{Result, anyhow};
use razor_colorspace::{ColorSpace, ConversionParams, Hint, MediaColor, SequenceColor, conversion_for_clip, lut};
use razor_core::registry::{self, EffectKind};
use razor_core::{FrameBlend, FrameGraph, Layer, LayerSource, MediaId, Project, ResolvedEffect, Rgba, SequenceId, Time, resolve_frame};
use razor_export::{FrameRenderer, FrameTarget, PixelLayout};
use razor_media::{ColorInfo, RgbaConverter, VideoFrame};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

/// Transitions this compositor draws.
pub const TRANSITIONS: [&str; 3] = ["razor.transition.cross_dissolve", "razor.transition.dip_to_black", "razor.transition.dip_to_white"];

/// A frame the CPU compositor can't draw, with what's in the way.
#[derive(Clone, Debug, PartialEq)]
pub struct Unsupported(pub Vec<String>);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the CPU compositor can't draw this yet: {}", self.0.join("; "))
    }
}

impl std::error::Error for Unsupported {}

// ------------------------------------------------------------------------------- what it can draw

/// Everything in `graph` this compositor can't draw (empty: it draws the frame exactly).
pub fn unsupported(graph: &FrameGraph) -> Vec<String> {
    let mut why = Vec::new();
    check_graph(graph, &mut why);
    why.dedup();
    why
}

fn check_graph(g: &FrameGraph, why: &mut Vec<String>) {
    for l in &g.layers {
        check_layer(l, why);
    }
    if !g.captions.is_empty() {
        why.push("burned-in captions".into());
    }
}

fn check_layer(l: &Layer, why: &mut Vec<String>) {
    match &l.source {
        LayerSource::Media { blend, .. } => {
            if *blend != FrameBlend::Nearest {
                why.push(format!("frame blending ({blend:?}) on {}", l.item));
            }
        }
        LayerSource::Nested { graph } => check_graph(graph, why),
        LayerSource::Generator { effect } if effect.kind == "razor.gen.solid" => {}
        LayerSource::Generator { effect } => why.push(format!("generator {} on {}", effect.kind, l.item)),
        LayerSource::Title { .. } => why.push(format!("title {}", l.item)),
        LayerSource::Shape { .. } => why.push(format!("shape {}", l.item)),
        LayerSource::Adjustment => why.push(format!("adjustment layer {}", l.item)),
        LayerSource::Transition { kind, from, to, .. } => {
            if !TRANSITIONS.contains(&kind.as_str()) {
                why.push(format!("transition {kind} on {}", l.item));
            }
            for side in from.iter().chain(to.iter()) {
                check_layer(side, why);
            }
        }
    }
    for e in &l.effects {
        if is_audio_effect(&e.kind) {
            continue;
        }
        if e.mask.is_some() {
            why.push(format!("mask on {} of {}", e.kind, l.item));
        }
        match e.kind.as_str() {
            "razor.transform" => {}
            "razor.opacity" => {
                let blend = e.params.get("blend").map(|v| v.as_str()).unwrap_or("normal");
                if !(blend.is_empty() || blend == "normal") {
                    why.push(format!("blend mode {blend} on {}", l.item));
                }
            }
            k => why.push(format!("effect {k} on {}", l.item)),
        }
    }
}

fn is_audio_effect(kind: &str) -> bool {
    registry::get(kind).map(|d| matches!(d.kind, EffectKind::Audio | EffectKind::AudioTransition)).unwrap_or(false)
}

// ------------------------------------------------------------------------------------- canvas

/// Premultiplied RGBA, display-referred, row-major, no padding.
#[derive(Clone, Debug, Default)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Canvas {
        Canvas { width, height, px: vec![[0.0; 4]; width as usize * height as usize] }
    }

    /// Resize (contents undefined) without reallocating when the size didn't change.
    pub fn reset(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.px.resize(width as usize * height as usize, [0.0; 4]);
    }

    pub fn fill(&mut self, c: [f32; 4]) {
        self.px.fill(c);
    }

    pub fn get(&self, x: u32, y: u32) -> [f32; 4] {
        self.px[y as usize * self.width as usize + x as usize]
    }

    /// Straight-alpha 8-bit RGBA of pixel (x, y).
    pub fn rgba8(&self, x: u32, y: u32) -> [u8; 4] {
        to_u8(self.get(x, y))
    }

    /// Write straight-alpha 8-bit RGBA rows, `stride` bytes apart.
    pub fn write_rgba8(&self, out: &mut [u8], stride: usize) {
        let w = self.width as usize;
        for (y, row) in self.px.chunks_exact(w.max(1)).enumerate() {
            let dst = &mut out[y * stride..y * stride + w * 4];
            for (d, s) in dst.chunks_exact_mut(4).zip(row) {
                d.copy_from_slice(&to_u8(*s));
            }
        }
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut v = vec![0u8; self.width as usize * self.height as usize * 4];
        self.write_rgba8(&mut v, self.width as usize * 4);
        v
    }
}

fn to_u8(p: [f32; 4]) -> [u8; 4] {
    let a = p[3].clamp(0.0, 1.0);
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    if a <= 0.0 {
        return [0, 0, 0, 0];
    }
    if a >= 0.9999 {
        return [q(p[0]), q(p[1]), q(p[2]), 255];
    }
    [q(p[0] / a), q(p[1] / a), q(p[2] / a), q(a)]
}

fn premul(c: Rgba, opacity: f32) -> [f32; 4] {
    let a = (c.a * opacity).clamp(0.0, 1.0);
    [c.r * a, c.g * a, c.b * a, a]
}

#[inline]
fn over(dst: &mut [f32; 4], src: [f32; 4]) {
    let k = 1.0 - src[3];
    for c in 0..4 {
        dst[c] = src[c] + dst[c] * k;
    }
}

/// Run `f(y, row)` for rows `y0..y1` of `px` (rows `width` long), split over a few threads when
/// the work is big enough to be worth it.
fn par_rows(px: &mut [[f32; 4]], width: usize, y0: usize, y1: usize, f: &(dyn Fn(usize, &mut [[f32; 4]]) + Sync)) {
    if y1 <= y0 || width == 0 {
        return;
    }
    let rows = &mut px[y0 * width..y1 * width];
    let n = (y1 - y0) * width;
    let threads = if n < 200_000 { 1 } else { worker_threads() };
    if threads <= 1 {
        for (i, row) in rows.chunks_exact_mut(width).enumerate() {
            f(y0 + i, row);
        }
        return;
    }
    let band = (y1 - y0).div_ceil(threads);
    std::thread::scope(|s| {
        for (b, chunk) in rows.chunks_mut(band * width).enumerate() {
            s.spawn(move || {
                for (i, row) in chunk.chunks_exact_mut(width).enumerate() {
                    f(y0 + b * band + i, row);
                }
            });
        }
    });
}

fn worker_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4)
}

// ---------------------------------------------------------------------------------- placement

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Fit {
    Fit,
    Fill,
    Stretch,
    None,
}

/// A layer's intrinsic transform and opacity, read with the registry defaults.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Placement {
    pub fit: Fit,
    pub position: [f64; 2],
    /// Total scale factors (scale times scale width / height, as fractions).
    pub scale: [f64; 2],
    /// Degrees clockwise.
    pub rotation: f64,
    pub anchor: [f64; 2],
    /// Fractions of the source cut from the left, top, right and bottom.
    pub crop: [f64; 4],
    pub flip_h: bool,
    pub flip_v: bool,
    pub opacity: f32,
}

impl Default for Placement {
    fn default() -> Self {
        Placement {
            fit: Fit::Fit,
            position: [0.5, 0.5],
            scale: [1.0, 1.0],
            rotation: 0.0,
            anchor: [0.5, 0.5],
            crop: [0.0; 4],
            flip_h: false,
            flip_v: false,
            opacity: 1.0,
        }
    }
}

fn num(e: &ResolvedEffect, name: &str, default: f64) -> f64 {
    e.params.get(name).map(|v| v.f()).filter(|v| v.is_finite()).unwrap_or(default)
}

fn vec2(e: &ResolvedEffect, name: &str, default: [f64; 2]) -> [f64; 2] {
    e.params.get(name).map(|v| v.as_vec2()).filter(|v| v[0].is_finite() && v[1].is_finite()).unwrap_or(default)
}

impl Placement {
    pub fn of(layer: &Layer) -> Placement {
        let mut p = Placement::default();
        if let Some(e) = layer.effect("razor.transform") {
            p.fit = match e.params.get("fit").map(|v| v.as_str()).unwrap_or("fit") {
                "fill" => Fit::Fill,
                "stretch" => Fit::Stretch,
                "none" => Fit::None,
                _ => Fit::Fit,
            };
            p.position = vec2(e, "position", [0.5, 0.5]);
            let s = num(e, "scale", 100.0) / 100.0;
            p.scale = [(s * num(e, "scale_x", 100.0) / 100.0).max(0.0), (s * num(e, "scale_y", 100.0) / 100.0).max(0.0)];
            p.rotation = num(e, "rotation", 0.0);
            p.anchor = vec2(e, "anchor", [0.5, 0.5]);
            p.crop = ["crop_left", "crop_top", "crop_right", "crop_bottom"].map(|k| (num(e, k, 0.0) / 100.0).clamp(0.0, 1.0));
            p.flip_h = e.params.get("flip_h").map(|v| v.as_bool()).unwrap_or(false);
            p.flip_v = e.params.get("flip_v").map(|v| v.as_bool()).unwrap_or(false);
        }
        if let Some(e) = layer.effect("razor.opacity") {
            p.opacity = (num(e, "opacity", 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        }
        p
    }
}

/// Where a source lands in an output canvas: the inverse map from output pixel coordinates to
/// source coordinates (display orientation, before flips) and everything the samplers need.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Geometry {
    /// Source size in source pixels.
    pub src: [f64; 2],
    /// Size the whole source is drawn at in output pixels, before rotation.
    pub drawn: [f64; 2],
    /// u = a*x + b*y + c, v = d*x + e*y + f for output coordinates (x, y).
    pub inv: [f64; 6],
    /// Output-space bounding box of the visible (cropped) source: x0, y0, x1, y1, clamped.
    pub bbox: [i64; 4],
    /// Not rotated (a multiple of 360 degrees).
    pub upright: bool,
    /// Output position of the top-left of the uncropped, unflipped source when upright.
    pub origin: [f64; 2],
    pub crop: [f64; 4],
    pub flip_h: bool,
    pub flip_v: bool,
}

/// Place a `src` sized source in an `out` sized canvas showing a `seq` sized frame.
pub fn geometry(p: &Placement, src: [f64; 2], seq: [f64; 2], out: [f64; 2]) -> Option<Geometry> {
    let [sw, sh] = src;
    let [w, h] = seq;
    if sw <= 0.0 || sh <= 0.0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let base = match p.fit {
        Fit::Fit => {
            let s = (w / sw).min(h / sh);
            [s, s]
        }
        Fit::Fill => {
            let s = (w / sw).max(h / sh);
            [s, s]
        }
        Fit::Stretch => [w / sw, h / sh],
        Fit::None => [1.0, 1.0],
    };
    let (fx, fy) = (base[0] * p.scale[0], base[1] * p.scale[1]);
    let (kx, ky) = (out[0] / w, out[1] / h);
    if fx <= 1e-9 || fy <= 1e-9 || p.crop[0] + p.crop[2] >= 1.0 || p.crop[1] + p.crop[3] >= 1.0 {
        return None;
    }
    let rot = p.rotation.rem_euclid(360.0);
    let upright = rot < 1e-9 || (360.0 - rot) < 1e-9;
    let (s, c) = if upright { (0.0, 1.0) } else { rot.to_radians().sin_cos() };
    let (px, py) = (p.position[0] * w, p.position[1] * h);
    let (ax, ay) = (p.anchor[0] * sw, p.anchor[1] * sh);
    let inv = [
        c / (kx * fx),
        s / (ky * fx),
        (-c * px - s * py) / fx + ax,
        -s / (kx * fy),
        c / (ky * fy),
        (s * px - c * py) / fy + ay,
    ];
    let fwd = |u: f64, v: f64| -> (f64, f64) {
        let (du, dv) = (fx * (u - ax), fy * (v - ay));
        (kx * (px + c * du - s * dv), ky * (py + s * du + c * dv))
    };
    let (u0, u1) = (p.crop[0] * sw, (1.0 - p.crop[2]) * sw);
    let (v0, v1) = (p.crop[1] * sh, (1.0 - p.crop[3]) * sh);
    let corners = [fwd(u0, v0), fwd(u1, v0), fwd(u0, v1), fwd(u1, v1)];
    let minx = corners.iter().map(|q| q.0).fold(f64::INFINITY, f64::min);
    let maxx = corners.iter().map(|q| q.0).fold(f64::NEG_INFINITY, f64::max);
    let miny = corners.iter().map(|q| q.1).fold(f64::INFINITY, f64::min);
    let maxy = corners.iter().map(|q| q.1).fold(f64::NEG_INFINITY, f64::max);
    let clamp = |v: f64, hi: f64| v.clamp(0.0, hi) as i64;
    let bbox = [clamp(minx.floor() - 1.0, out[0]), clamp(miny.floor() - 1.0, out[1]), clamp(maxx.ceil() + 1.0, out[0]), clamp(maxy.ceil() + 1.0, out[1])];
    if bbox[2] <= bbox[0] || bbox[3] <= bbox[1] {
        return None;
    }
    let o = fwd(0.0, 0.0);
    Some(Geometry {
        src,
        drawn: [kx * fx * sw, ky * fy * sh],
        inv,
        bbox,
        upright,
        origin: [o.0, o.1],
        crop: p.crop,
        flip_h: p.flip_h,
        flip_v: p.flip_v,
    })
}

/// The image size to ask for: the drawn size, unless that is absurdly big (a huge zoom), then
/// something capped that the bilinear sampler scales up.
pub fn image_size(g: &Geometry, out: [f64; 2]) -> (u32, u32) {
    let (mut w, mut h) = (g.drawn[0].round().max(1.0), g.drawn[1].round().max(1.0));
    let cap_area = (4.0 * out[0] * out[1]).max(1.0);
    let f = (cap_area / (w * h)).sqrt().min(16384.0 / w).min(16384.0 / h).min(1.0);
    if f < 1.0 {
        w = (w * f).floor().max(1.0);
        h = (h * f).floor().max(1.0);
    }
    (w as u32, h as u32)
}

// ------------------------------------------------------------------------------------ texels

/// A source the samplers read from: premultiplied texels, transparent outside.
trait Texels: Sync {
    fn size(&self) -> (u32, u32);
    fn get(&self, x: u32, y: u32) -> [f32; 4];
}

struct Rgba8Image<'a> {
    w: u32,
    h: u32,
    data: &'a [u8],
}

const INV255: f32 = 1.0 / 255.0;

impl Texels for Rgba8Image<'_> {
    fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }
    #[inline]
    fn get(&self, x: u32, y: u32) -> [f32; 4] {
        let i = (y as usize * self.w as usize + x as usize) * 4;
        let p = &self.data[i..i + 4];
        let a = p[3] as f32 * INV255;
        [p[0] as f32 * INV255 * a, p[1] as f32 * INV255 * a, p[2] as f32 * INV255 * a, a]
    }
}

impl Texels for Canvas {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    #[inline]
    fn get(&self, x: u32, y: u32) -> [f32; 4] {
        self.px[y as usize * self.width as usize + x as usize]
    }
}

struct Solid {
    w: u32,
    h: u32,
    c: [f32; 4],
}

impl Texels for Solid {
    fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }
    #[inline]
    fn get(&self, _: u32, _: u32) -> [f32; 4] {
        self.c
    }
}

#[inline]
fn bilinear<T: Texels + ?Sized>(t: &T, tx: f64, ty: f64) -> [f32; 4] {
    let (w, h) = t.size();
    let x0 = tx.floor();
    let y0 = ty.floor();
    let fx = (tx - x0) as f32;
    let fy = (ty - y0) as f32;
    let (x0, y0) = (x0 as i64, y0 as i64);
    let fetch = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 { [0.0; 4] } else { t.get(x as u32, y as u32) }
    };
    let (a, b, c, d) = (fetch(x0, y0), fetch(x0 + 1, y0), fetch(x0, y0 + 1), fetch(x0 + 1, y0 + 1));
    let mut o = [0.0f32; 4];
    for k in 0..4 {
        let top = a[k] + (b[k] - a[k]) * fx;
        let bot = c[k] + (d[k] - c[k]) * fx;
        o[k] = top + (bot - top) * fy;
    }
    o
}

/// Draw `tex` (standing for the whole source, at any resolution) over `dst` with `g`.
fn draw<T: Texels>(dst: &mut Canvas, g: &Geometry, tex: &T, opacity: f32) {
    let (iw, ih) = tex.size();
    let width = dst.width as usize;
    let [bx0, by0, bx1, by1] = g.bbox;
    let exact = g.upright && (g.drawn[0] - iw as f64).abs() < 1.0 && (g.drawn[1] - ih as f64).abs() < 1.0;
    if exact {
        // Pixel copy: texel (i, j) of the image lands on output pixel (ox + i, oy + j).
        let ox = g.origin[0].round() as i64;
        let oy = g.origin[1].round() as i64;
        let cl = ((g.crop[0] * iw as f64).round() as i64).clamp(0, iw as i64);
        let cr = (iw as i64 - (g.crop[2] * iw as f64).round() as i64).clamp(cl, iw as i64);
        let ct = ((g.crop[1] * ih as f64).round() as i64).clamp(0, ih as i64);
        let cb = (ih as i64 - (g.crop[3] * ih as f64).round() as i64).clamp(ct, ih as i64);
        let x0 = (ox + cl).max(0);
        let x1 = (ox + cr).min(width as i64);
        let y0 = (oy + ct).max(0);
        let y1 = (oy + cb).min(dst.height as i64);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (fh, fv) = (g.flip_h, g.flip_v);
        par_rows(&mut dst.px, width, y0 as usize, y1 as usize, &|y, row| {
            let j = y as i64 - oy;
            let ty = if fv { ih as i64 - 1 - j } else { j } as u32;
            for x in x0..x1 {
                let i = x - ox;
                let tx = if fh { iw as i64 - 1 - i } else { i } as u32;
                let mut s = tex.get(tx, ty);
                if opacity < 1.0 {
                    s = s.map(|v| v * opacity);
                }
                over(&mut row[x as usize], s);
            }
        });
        return;
    }
    let [a, b, c, d, e, f] = g.inv;
    let [sw, sh] = g.src;
    let (u0, u1) = (g.crop[0] * sw, (1.0 - g.crop[2]) * sw);
    let (v0, v1) = (g.crop[1] * sh, (1.0 - g.crop[3]) * sh);
    let cropped = g.crop.iter().any(|c| *c > 0.0);
    let (kx, ky) = (iw as f64 / sw, ih as f64 / sh);
    let (fh, fv) = (g.flip_h, g.flip_v);
    par_rows(&mut dst.px, width, by0 as usize, by1 as usize, &|y, row| {
        let yc = y as f64 + 0.5;
        for x in bx0..bx1 {
            let xc = x as f64 + 0.5;
            let u = a * xc + b * yc + c;
            let v = d * xc + e * yc + f;
            if u < -1.0 || v < -1.0 || u > sw + 1.0 || v > sh + 1.0 {
                continue;
            }
            if cropped && (u < u0 || u > u1 || v < v0 || v > v1) {
                continue;
            }
            let tu = if fh { sw - u } else { u };
            let tv = if fv { sh - v } else { v };
            let mut s = bilinear(tex, tu * kx - 0.5, tv * ky - 0.5);
            if s[3] <= 0.0 {
                continue;
            }
            if opacity < 1.0 {
                s = s.map(|v| v * opacity);
            }
            over(&mut row[x as usize], s);
        }
    });
}

// ------------------------------------------------------------------------- HDR and wide gamut

/// razor-media's color tags as ffmpeg names, read by razor-colorspace the way it reads a probe.
pub fn color_space(c: &ColorInfo) -> ColorSpace {
    use razor_media::{Matrix, Primaries, Transfer};
    let primaries = match c.primaries {
        Primaries::Bt709 => "bt709",
        Primaries::Bt601 => "smpte170m",
        Primaries::Bt2020 => "bt2020",
        Primaries::DisplayP3 => "smpte432",
    };
    let transfer = match c.transfer {
        Transfer::Bt709 => "bt709",
        Transfer::Srgb => "iec61966-2-1",
        Transfer::Pq => "smpte2084",
        Transfer::Hlg => "arib-std-b67",
        Transfer::Linear => "linear",
    };
    let (matrix, rgb) = match c.matrix {
        Matrix::Bt601 => ("smpte170m", false),
        Matrix::Bt709 => ("bt709", false),
        Matrix::Bt2020Ncl => ("bt2020nc", false),
        Matrix::Rgb => ("gbr", true),
    };
    ColorSpace::from_ffmpeg(primaries, transfer, matrix, c.full_range, Hint { width: 0, height: 0, rgb, still: rgb })
}

/// Points per side of the 3D LUT a clip's conversion is sampled into.
pub const LUT_POINTS: usize = 33;

/// A clip's conversion to the working space as a 3D LUT over R'G'B'.
pub struct ToDisplay {
    lattice: Vec<[f32; 3]>,
}

impl ToDisplay {
    /// None when the clip needs no conversion (plain Rec.709 and sRGB).
    pub fn new(p: &ConversionParams) -> Option<ToDisplay> {
        if p.is_identity() {
            return None;
        }
        Some(ToDisplay { lattice: lut::lattice(p, LUT_POINTS) })
    }

    pub fn apply(&self, rgba: &mut [u8]) {
        let lattice = &self.lattice;
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let rows = |chunk: &mut [u8]| {
            for px in chunk.chunks_exact_mut(4) {
                let c = lut::sample(lattice, LUT_POINTS, [px[0] as f32 * INV255, px[1] as f32 * INV255, px[2] as f32 * INV255]);
                px[0] = q(c[0]);
                px[1] = q(c[1]);
                px[2] = q(c[2]);
            }
        };
        let threads = if rgba.len() < 800_000 { 1 } else { worker_threads() };
        let per = ((rgba.len() / 4).div_ceil(threads) * 4).max(4);
        std::thread::scope(|s| {
            for chunk in rgba.chunks_mut(per) {
                s.spawn(move || rows(chunk));
            }
        });
    }
}

// ------------------------------------------------------------------------------- media frames

/// The last picture converted for a clip: (frame pts, width, height) and its pixels.
struct Converted {
    key: (Time, u32, u32),
    conv: RgbaConverter,
    image: Option<image::RgbaImage>,
}

/// Time spent so far, in seconds.
#[derive(Copy, Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct CpuStats {
    pub frames: u64,
    pub decode_s: f64,
    /// swscale conversion, rotation and the color conversion.
    pub convert_s: f64,
    pub composite_s: f64,
    pub decoders_opened: u64,
}

pub struct CpuCompositor {
    decoders: MediaDecoders,
    converted: HashMap<(MediaId, u64), Converted>,
    /// Conversion per (media, color tags) for the sequence being drawn.
    color: HashMap<(MediaId, ColorInfo), Option<Arc<ToDisplay>>>,
    seq_color: SequenceColor,
    media_color: BTreeMap<MediaId, MediaColor>,
    pool: Vec<Canvas>,
    pub stats: CpuStats,
}

impl CpuCompositor {
    /// `sequence` is the one being exported or shown: its color settings apply to every clip,
    /// nested ones too.
    pub fn new(project: &Project, sequence: SequenceId) -> CpuCompositor {
        CpuCompositor {
            decoders: MediaDecoders::new(project),
            converted: HashMap::new(),
            color: HashMap::new(),
            seq_color: project.sequence(sequence).map(|s| s.settings.color.clone()).unwrap_or_default(),
            media_color: project.settings.media_color.clone(),
            pool: Vec::new(),
            stats: CpuStats::default(),
        }
    }

    /// Draw `graph` into `out` at `width` x `height` (the graph's frame scaled to that size).
    pub fn render(&mut self, graph: &FrameGraph, width: u32, height: u32, out: &mut Canvas) -> Result<()> {
        let why = unsupported(graph);
        if !why.is_empty() {
            return Err(Unsupported(why).into());
        }
        self.decoders.begin_frame();
        let t0 = Instant::now();
        let before = self.decoders.decode_s + self.stats.convert_s;
        out.reset(width, height);
        let res = self.draw_graph(graph, out, 0);
        // Decoders (and their converted pictures) of clips that weren't on screen go.
        for k in self.decoders.end_frame() {
            self.converted.remove(&k);
        }
        res?;
        self.stats.frames += 1;
        self.stats.decode_s = self.decoders.decode_s;
        self.stats.decoders_opened = self.decoders.opened;
        let media = self.decoders.decode_s + self.stats.convert_s - before;
        self.stats.composite_s += (t0.elapsed().as_secs_f64() - media).max(0.0);
        Ok(())
    }

    fn canvas(&mut self, w: u32, h: u32) -> Canvas {
        let mut c = self.pool.pop().unwrap_or_default();
        c.reset(w, h);
        c.fill([0.0; 4]);
        c
    }

    fn draw_graph(&mut self, g: &FrameGraph, out: &mut Canvas, scope: u64) -> Result<()> {
        out.fill(premul(g.background, 1.0));
        let seq = [g.width as f64, g.height as f64];
        for l in &g.layers {
            self.draw_layer(l, seq, out, scope)?;
        }
        Ok(())
    }

    fn draw_layer(&mut self, l: &Layer, seq: [f64; 2], dst: &mut Canvas, scope: u64) -> Result<()> {
        let p = Placement::of(l);
        let out = [dst.width as f64, dst.height as f64];
        let scope = scope_key(scope, l.item);
        match &l.source {
            LayerSource::Media { media, time, .. } => {
                if p.opacity <= 0.0 {
                    return Ok(());
                }
                let frame = self.decoders.decode(*media, scope, *time)?;
                let (dw, dh) = frame.display_size();
                let Some(g) = geometry(&p, [dw as f64, dh as f64], seq, out) else { return Ok(()) };
                let (iw, ih) = image_size(&g, out);
                let key = (*media, scope);
                self.convert(key, &frame, iw, ih)?;
                let img = self.converted[&key].image.as_ref().expect("converted above");
                draw(dst, &g, &Rgba8Image { w: img.width(), h: img.height(), data: img.as_raw() }, p.opacity);
            }
            LayerSource::Generator { effect } => {
                let Some(g) = geometry(&p, seq, seq, out) else { return Ok(()) };
                let (iw, ih) = image_size(&g, out);
                draw(dst, &g, &Solid { w: iw, h: ih, c: premul(effect.color("color"), 1.0) }, p.opacity);
            }
            LayerSource::Nested { graph } => {
                let src = [graph.width as f64, graph.height as f64];
                let Some(g) = geometry(&p, src, seq, out) else { return Ok(()) };
                let (iw, ih) = image_size(&g, out);
                let mut c = self.canvas(iw, ih);
                self.draw_graph(graph, &mut c, scope)?;
                draw(dst, &g, &c, p.opacity);
                self.pool.push(c);
            }
            LayerSource::Transition { kind, progress, from, to, .. } => {
                let (w, h) = (dst.width, dst.height);
                let mut a = self.canvas(w, h);
                let mut b = self.canvas(w, h);
                if let Some(f) = from {
                    self.draw_layer(f, seq, &mut a, scope)?;
                }
                if let Some(t) = to {
                    self.draw_layer(t, seq, &mut b, scope)?;
                }
                mix_transition(kind, *progress as f32, &mut a, &b);
                composite(dst, &a);
                self.pool.push(a);
                self.pool.push(b);
            }
            other => return Err(anyhow!("can't draw {other:?}")),
        }
        Ok(())
    }

    /// The color conversion for `media` with these tags (None: none needed).
    fn to_display(&mut self, media: MediaId, c: &ColorInfo) -> Option<Arc<ToDisplay>> {
        let (seq, mc) = (&self.seq_color, &self.media_color);
        self.color
            .entry((media, *c))
            .or_insert_with(|| {
                let p = conversion_for_clip(&color_space(c), seq, &mc.get(&media).cloned().unwrap_or_default());
                ToDisplay::new(&p).map(Arc::new)
            })
            .clone()
    }

    fn convert(&mut self, key: (MediaId, u64), frame: &VideoFrame, w: u32, h: u32) -> Result<()> {
        let want = (frame.pts, w, h);
        if self.converted.get(&key).map(|c| c.key == want && c.image.is_some()).unwrap_or(false) {
            return Ok(());
        }
        let t0 = Instant::now();
        let lut = self.to_display(key.0, &frame.color);
        let c = self.converted.entry(key).or_insert_with(|| Converted { key: want, conv: RgbaConverter::new(), image: None });
        let mut img = c.conv.convert(frame, w, h).map_err(|e| anyhow!("converting a frame of media {}: {e:#}", key.0))?;
        if let Some(l) = lut {
            l.apply(img.as_mut());
        }
        c.key = want;
        c.image = Some(img);
        self.stats.convert_s += t0.elapsed().as_secs_f64();
        Ok(())
    }
}

/// Mix the two sides of a transition into `a` (premultiplied).
fn mix_transition(kind: &str, p: f32, a: &mut Canvas, b: &Canvas) {
    let p = p.clamp(0.0, 1.0);
    let lerp = |x: [f32; 4], y: [f32; 4], t: f32| -> [f32; 4] { [0, 1, 2, 3].map(|k| x[k] + (y[k] - x[k]) * t) };
    let dip = match kind {
        "razor.transition.dip_to_black" => Some([0.0, 0.0, 0.0, 1.0]),
        "razor.transition.dip_to_white" => Some([1.0, 1.0, 1.0, 1.0]),
        _ => None,
    };
    let width = a.width as usize;
    let height = a.height as usize;
    let bpx = &b.px;
    par_rows(&mut a.px, width, 0, height, &|y, row| {
        let brow = &bpx[y * width..(y + 1) * width];
        for (d, s) in row.iter_mut().zip(brow) {
            *d = match dip {
                None => lerp(*d, *s, p),
                Some(c) if p < 0.5 => lerp(*d, c, p * 2.0),
                Some(c) => lerp(c, *s, (p - 0.5) * 2.0),
            };
        }
    });
}

/// `src` over `dst`, same size.
fn composite(dst: &mut Canvas, src: &Canvas) {
    let width = dst.width as usize;
    let height = dst.height as usize;
    let spx = &src.px;
    par_rows(&mut dst.px, width, 0, height, &|y, row| {
        for (d, s) in row.iter_mut().zip(&spx[y * width..(y + 1) * width]) {
            if s[3] > 0.0 {
                over(d, *s);
            }
        }
    });
}

// ----------------------------------------------------------------------- export's FrameRenderer

/// razor-export's `FrameRenderer` over the CPU compositor: resolves the sequence at each time
/// and draws it at the target size. Writes `Rgba8` only.
pub struct CpuFrameRenderer {
    project: Project,
    sequence: SequenceId,
    comp: CpuCompositor,
    canvas: Canvas,
    /// Seconds spent inside `render` (resolve, decode, convert, composite, copy out).
    pub render_s: f64,
}

impl CpuFrameRenderer {
    pub fn new(project: Project, sequence: SequenceId) -> CpuFrameRenderer {
        let comp = CpuCompositor::new(&project, sequence);
        CpuFrameRenderer { project, sequence, comp, canvas: Canvas::default(), render_s: 0.0 }
    }

    pub fn stats(&self) -> CpuStats {
        self.comp.stats
    }

    /// Draw the sequence at `time` at `width` x `height` and return the canvas.
    pub fn draw(&mut self, time: Time, width: u32, height: u32) -> Result<&Canvas> {
        let graph = resolve_frame(&self.project, self.sequence, time).ok_or_else(|| anyhow!("sequence {} didn't resolve at {time}", self.sequence))?;
        self.comp.render(&graph, width, height, &mut self.canvas)?;
        Ok(&self.canvas)
    }
}

impl FrameRenderer for CpuFrameRenderer {
    fn supports(&self, layout: PixelLayout) -> bool {
        layout == PixelLayout::Rgba8
    }

    fn render(&mut self, time: Time, target: &mut FrameTarget<'_>) -> Result<()> {
        if target.layout != PixelLayout::Rgba8 {
            return Err(anyhow!("the CPU compositor only writes RGBA8"));
        }
        let t0 = Instant::now();
        let (w, h) = (target.width, target.height);
        self.draw(time, w, h)?;
        let stride = target.stride;
        self.canvas.write_rgba8(target.data, stride);
        self.render_s += t0.elapsed().as_secs_f64();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{ItemId, Rate, TrackId, Value};
    use std::collections::BTreeMap;

    fn effect(kind: &str, params: &[(&str, Value)]) -> ResolvedEffect {
        ResolvedEffect {
            id: razor_core::EffectId(1),
            kind: kind.into(),
            params: params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>(),
            mask: None,
        }
    }

    fn matte(item: u64, color: Rgba, effects: Vec<ResolvedEffect>) -> Layer {
        Layer {
            item: ItemId(item),
            track: TrackId(1),
            local: Time::ZERO,
            duration: Time::from_secs(1.0),
            source: LayerSource::Generator { effect: effect("razor.gen.solid", &[("color", Value::Color(color))]) },
            effects,
        }
    }

    fn graph(w: u32, h: u32, layers: Vec<Layer>) -> FrameGraph {
        FrameGraph { width: w, height: h, rate: Rate::FPS_30, time: Time::ZERO, background: Rgba::hex("#14213d").unwrap(), layers, captions: Vec::new() }
    }

    fn render(g: &FrameGraph, w: u32, h: u32) -> Canvas {
        let p = Project::new("t");
        let s = p.active_sequence.unwrap();
        let mut c = CpuCompositor::new(&p, s);
        let mut out = Canvas::default();
        c.render(g, w, h, &mut out).unwrap();
        out
    }

    fn transform(params: &[(&str, Value)]) -> ResolvedEffect {
        effect("razor.transform", params)
    }

    #[test]
    fn mattes_and_opacity_match_the_gpu_fallback() {
        // The demo project's numbers: red, then yellow at 50% over it.
        let red = matte(1, Rgba::hex("#d62828").unwrap(), vec![]);
        let yellow = matte(2, Rgba::hex("#fcbe48").unwrap(), vec![effect("razor.opacity", &[("opacity", Value::Float(50.0)), ("blend", Value::Choice("normal".into()))])]);
        let c = render(&graph(108, 192, vec![red.clone(), yellow]), 108, 192);
        assert_eq!(c.rgba8(54, 96), [233, 115, 56, 255]);
        let c = render(&graph(108, 192, vec![red]), 54, 96);
        assert_eq!(c.rgba8(10, 10), [214, 40, 40, 255]);
        let c = render(&graph(108, 192, vec![]), 54, 96);
        assert_eq!(c.rgba8(0, 0), [20, 33, 61, 255]);
    }

    #[test]
    fn fit_fill_none_geometry() {
        let seq = [1080.0, 1920.0];
        let land = [1920.0, 1080.0];
        let fit = geometry(&Placement::default(), land, seq, seq).unwrap();
        assert!((fit.drawn[0] - 1080.0).abs() < 1e-6 && (fit.drawn[1] - 607.5).abs() < 1e-6, "{:?}", fit.drawn);
        assert!((fit.origin[1] - 656.25).abs() < 1e-6);
        let fill = geometry(&Placement { fit: Fit::Fill, ..Default::default() }, land, seq, seq).unwrap();
        assert!((fill.drawn[1] - 1920.0).abs() < 1e-6 && (fill.drawn[0] - 3413.333).abs() < 1e-2);
        assert_eq!(fill.bbox, [0, 0, 1080, 1920]);
        let none = geometry(&Placement { fit: Fit::None, ..Default::default() }, land, seq, seq).unwrap();
        assert_eq!(none.drawn, [1920.0, 1080.0]);
        assert_eq!(none.origin, [-420.0, 420.0]);
        // Half-size output: everything halves.
        let half = geometry(&Placement::default(), land, seq, [540.0, 960.0]).unwrap();
        assert!((half.drawn[0] - 540.0).abs() < 1e-6);
        // The inverse maps the output center to the source center.
        let [a, b, c, d, e, f] = fill.inv;
        let (u, v) = (a * 540.0 + b * 960.0 + c, d * 540.0 + e * 960.0 + f);
        assert!((u - 960.0).abs() < 1e-6 && (v - 540.0).abs() < 1e-6);
    }

    #[test]
    fn transform_moves_scales_crops_and_rotates_a_matte() {
        let white = Rgba::hex("#ffffff").unwrap();
        let bg = [20, 33, 61, 255];
        // Half size, centered: covers the middle 50 x 100 of a 100 x 200 frame.
        let l = matte(1, white, vec![transform(&[("scale", Value::Float(50.0))])]);
        let c = render(&graph(100, 200, vec![l]), 100, 200);
        assert_eq!(c.rgba8(50, 100), [255, 255, 255, 255]);
        assert_eq!(c.rgba8(26, 51), [255, 255, 255, 255]);
        assert_eq!(c.rgba8(24, 100), bg);
        assert_eq!(c.rgba8(50, 49), bg);
        // Moved to the top-left quarter.
        let l = matte(1, white, vec![transform(&[("scale", Value::Float(50.0)), ("position", Value::Vec2([0.25, 0.25]))])]);
        let c = render(&graph(100, 200, vec![l]), 100, 200);
        assert_eq!(c.rgba8(25, 50), [255, 255, 255, 255]);
        assert_eq!(c.rgba8(75, 150), bg);
        // Crop the left half away.
        let l = matte(1, white, vec![transform(&[("crop_left", Value::Float(50.0))])]);
        let c = render(&graph(100, 200, vec![l]), 100, 200);
        assert_eq!(c.rgba8(25, 100), bg);
        assert_eq!(c.rgba8(75, 100), [255, 255, 255, 255]);
        // Rotated 90 degrees: the 100 x 200 matte becomes 200 x 100 about the center, so the
        // top and bottom of the frame show background and the middle row is white.
        let l = matte(1, white, vec![transform(&[("rotation", Value::Float(90.0))])]);
        let c = render(&graph(100, 200, vec![l]), 100, 200);
        assert_eq!(c.rgba8(50, 10), bg);
        assert_eq!(c.rgba8(50, 100), [255, 255, 255, 255]);
        assert_eq!(c.rgba8(2, 100), [255, 255, 255, 255]);
    }

    #[test]
    fn flips_mirror_a_nested_picture() {
        // A nested 2-layer sequence: red background with a white left half.
        let white = Rgba::hex("#ffffff").unwrap();
        let left = matte(5, white, vec![transform(&[("crop_right", Value::Float(50.0))])]);
        let mut inner = graph(100, 200, vec![left]);
        inner.background = Rgba::hex("#ff0000").unwrap();
        let nested = |flip: bool| Layer {
            item: ItemId(9),
            track: TrackId(1),
            local: Time::ZERO,
            duration: Time::from_secs(1.0),
            source: LayerSource::Nested { graph: Box::new(inner.clone()) },
            effects: vec![transform(&[("flip_h", Value::Bool(flip))])],
        };
        let c = render(&graph(100, 200, vec![nested(false)]), 100, 200);
        assert_eq!(c.rgba8(20, 100), [255, 255, 255, 255]);
        assert_eq!(c.rgba8(80, 100), [255, 0, 0, 255]);
        let c = render(&graph(100, 200, vec![nested(true)]), 100, 200);
        assert_eq!(c.rgba8(20, 100), [255, 0, 0, 255]);
        assert_eq!(c.rgba8(80, 100), [255, 255, 255, 255]);
    }

    #[test]
    fn dissolves_and_dips() {
        let red = matte(1, Rgba::hex("#ff0000").unwrap(), vec![]);
        let blue = matte(2, Rgba::hex("#0000ff").unwrap(), vec![]);
        let trans = |kind: &str, p: f64| Layer {
            item: ItemId(2),
            track: TrackId(1),
            local: Time::ZERO,
            duration: Time::from_secs(1.0),
            source: LayerSource::Transition { kind: kind.into(), progress: p, params: BTreeMap::new(), from: Some(Box::new(red.clone())), to: Some(Box::new(blue.clone())) },
            effects: vec![],
        };
        let px = |kind: &str, p: f64| render(&graph(20, 20, vec![trans(kind, p)]), 20, 20).rgba8(10, 10);
        assert_eq!(px("razor.transition.cross_dissolve", 0.0), [255, 0, 0, 255]);
        assert_eq!(px("razor.transition.cross_dissolve", 0.5), [128, 0, 128, 255]);
        assert_eq!(px("razor.transition.cross_dissolve", 1.0), [0, 0, 255, 255]);
        assert_eq!(px("razor.transition.dip_to_black", 0.5), [0, 0, 0, 255]);
        assert_eq!(px("razor.transition.dip_to_black", 0.25), [128, 0, 0, 255]);
        assert_eq!(px("razor.transition.dip_to_white", 0.75), [128, 128, 255, 255]);
        // Fade in from nothing: the background shows through.
        let fade_in = Layer {
            source: LayerSource::Transition { kind: "razor.transition.cross_dissolve".into(), progress: 0.0, params: BTreeMap::new(), from: None, to: Some(Box::new(blue.clone())) },
            ..trans("razor.transition.cross_dissolve", 0.0)
        };
        assert_eq!(render(&graph(20, 20, vec![fade_in]), 20, 20).rgba8(3, 3), [20, 33, 61, 255]);
        assert!(!unsupported(&graph(20, 20, vec![trans("razor.transition.wipe", 0.5)])).is_empty());
    }

    #[test]
    fn refuses_what_it_cannot_draw() {
        let mut l = matte(1, Rgba::WHITE, vec![effect("razor.blur.gaussian", &[])]);
        let why = unsupported(&graph(10, 10, vec![l.clone()]));
        assert_eq!(why.len(), 1, "{why:?}");
        assert!(why[0].contains("razor.blur.gaussian"));
        l.effects = vec![effect("razor.opacity", &[("blend", Value::Choice("screen".into()))]), effect("razor.volume", &[])];
        let why = unsupported(&graph(10, 10, vec![l]));
        assert_eq!(why, vec![format!("blend mode screen on {}", ItemId(1))]);
    }

    #[test]
    fn hlg_goes_through_razor_colorspace() {
        use razor_media::{Matrix, Primaries, Transfer};
        let hlg = ColorInfo { matrix: Matrix::Bt2020Ncl, primaries: Primaries::Bt2020, transfer: Transfer::Hlg, full_range: false };
        let cs = color_space(&hlg);
        assert_eq!(cs, ColorSpace::BT2100_HLG);
        let p = conversion_for_clip(&cs, &SequenceColor::default(), &MediaColor::default());
        let t = ToDisplay::new(&p).expect("HLG needs converting");
        // 75% HLG gray (HDR reference white) lands near 90% like razor-colorspace says, black
        // stays black, and the LUT agrees with razor-colorspace's own CPU path.
        let mut px = [191u8, 191, 191, 255, 0, 0, 0, 255];
        t.apply(&mut px);
        let want = razor_colorspace::to_display([191.0 / 255.0; 3], &p).map(|v| (v * 255.0).round() as i32);
        assert!((px[0] as i32 - want[0]).abs() <= 2, "{px:?} vs {want:?}");
        assert!((215..=240).contains(&px[0]), "{px:?}");
        assert_eq!(&px[4..8], &[0, 0, 0, 255]);
        // Saturated colors too (the LUT's channel order and interpolation): within a few steps
        // of the exact conversion.
        for c in [[191u8, 0, 0], [0, 191, 0], [0, 0, 191], [191, 191, 0], [0, 191, 191], [255, 40, 200], [90, 60, 30]] {
            let mut px = [c[0], c[1], c[2], 255];
            t.apply(&mut px);
            let want = razor_colorspace::to_display(c.map(|v| v as f32 / 255.0), &p).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as i32);
            for k in 0..3 {
                assert!((px[k] as i32 - want[k]).abs() <= 8, "{c:?}: LUT {px:?}, exact {want:?}");
            }
        }
        let sdr = ColorInfo { matrix: Matrix::Bt709, primaries: Primaries::Bt709, transfer: Transfer::Bt709, full_range: false };
        assert!(ToDisplay::new(&conversion_for_clip(&color_space(&sdr), &SequenceColor::default(), &MediaColor::default())).is_none());
    }
}
