//! Library templates through the real compositor, against razor-templates' thumbnails.
//!
//! razor-templates places every layer with its font measurer (cosmic-text with Razor's fonts)
//! and draws the thumbnails with a CPU rasterizer that lays text out the same way. This test
//! renders the same frame through razor-render at 1080x1920 over the same stand-in footage and
//! checks:
//! - every title's text block is the size the measurer said (the renderer loads the same
//!   fonts: system, SF Pro, then the bundled Anton and Barlow Condensed);
//! - the picture matches the rasterizer at full size and the committed thumbnail
//!   (`assets/templates/previews/<id>.png`, 540x960) at half size.
//!
//! Writes `F:\Space\Razor\TestMedia\render\templates\<id> Sheet.png` (thumbnail | GPU | CPU
//! rasterizer, then the GPU vs CPU difference x4) and `<id> GPU.png`. Look at them.
//!
//! Everything here is generated (the stand-in footage is `preview::backdrop`), except the
//! McKnight Mustangs logo the committed thumbnails were drawn with, which lives on Baron's PC.
//! Without it the logo field falls back to Razor's mark, so the thumbnail comparison is
//! skipped for those templates and the GPU frame is checked against the CPU rasterizer drawing
//! the very same frame.

mod common;

use razor_core::*;
use razor_render::*;
use razor_templates::preview::{backdrop, backdrop_for, canvas, preview_fields, repo, MUSTANGS_LOGO};
use razor_templates::raster::{Img, Raster};
use razor_templates::{fonts, images, FieldKind};
use std::path::Path;
/// Media id for the stand-in footage under the template.
const BACKDROP: MediaId = MediaId(u64::MAX - 7);

struct Diff {
    mean: f64,
    p99: u8,
    over8: f64,
}

fn diff(a: &[u8], b: &[u8]) -> Diff {
    let mut hist = [0u64; 256];
    let mut n = 0u64;
    let mut sum = 0u64;
    for (p, q) in a.chunks(4).zip(b.chunks(4)) {
        for c in 0..3 {
            let d = (p[c] as i32 - q[c] as i32).unsigned_abs() as usize;
            hist[d] += 1;
            sum += d as u64;
            n += 1;
        }
    }
    let mut acc = 0;
    let mut p99 = 0;
    for (d, k) in hist.iter().enumerate() {
        acc += k;
        if acc as f64 >= n as f64 * 0.99 {
            p99 = d as u8;
            break;
        }
    }
    Diff { mean: sum as f64 / n as f64, p99, over8: hist[9..].iter().sum::<u64>() as f64 / n as f64 * 100.0 }
}

fn rgba_to_img(w: u32, h: u32, px: &[u8]) -> Img {
    let mut img = Img::new(w as usize, h as usize);
    for (d, s) in img.px.iter_mut().zip(px.chunks(4)) {
        let a = s[3] as f32 / 255.0;
        *d = [s[0] as f32 / 255.0 * a, s[1] as f32 / 255.0 * a, s[2] as f32 / 255.0 * a, a];
    }
    img
}

/// Text block of a title as the measurer sees it, in output pixels (unit 1 at 1080x1920).
fn measured(fs: &mut glyphon::cosmic_text::FontSystem, t: &Title, width: u32) -> Option<[f64; 2]> {
    let wrap = (t.max_width > 0.0).then(|| t.max_width * width as f64);
    let (buffer, _) = fonts::layout(fs, &t.text, &t.style, 1.0, wrap, &Vec::new());
    fonts::block_bounds(&buffer).map(|b| [(b[2] - b[0]) as f64, (b[3] - b[1]) as f64])
}

#[test]
fn templates_match_their_thumbnails() {
    let out_dir = common::dir("templates");
    let gpu = razor_gpu::open(None).expect("gpu");
    eprintln!("GPU: {}", gpu.describe());
    let mut r = Renderer::new(&gpu);
    r.wait_fonts();
    let mut up = Uploader::new(&gpu);
    let mut raster = Raster::new();
    // What the renderer loaded before it shared razor-fonts: system fonts and SF Pro only.
    let mut old_fs = glyphon::cosmic_text::FontSystem::new();
    for d in FONT_DIRS {
        if std::path::Path::new(d).is_dir() {
            old_fs.db_mut().load_fonts_dir(d);
        }
    }

    for id in ["mustangs-goal", "lower-third-tape"] {
        let t = razor_templates::get(id).unwrap_or_else(|| panic!("{id} not in the library"));
        let aspect = t.best_for.first().map(String::as_str).unwrap_or("16:9");
        assert_eq!(aspect, "9:16", "{id}: thumbnail canvas");
        let (w, h) = canvas(aspect, 1080);
        assert_eq!((w, h), (1080, 1920));

        // The project the thumbnail tool builds.
        let mut p = Project::new("templates");
        let seq = p.active_sequence.unwrap();
        let mut st = p.sequence(seq).unwrap().settings.clone();
        st.width = w;
        st.height = h;
        p.set_sequence_settings(seq, st).unwrap();
        let fields = preview_fields(t, false);
        for fd in t.fields.iter().filter(|f| f.kind == FieldKind::Image) {
            if let Some(path) = fields.get(&fd.id) {
                images::import_image(&mut p, path).unwrap();
            }
        }
        p.add_template(seq, t, Time::ZERO, None, &fields, None, fonts::FontMeasure::shared()).unwrap();
        let time = Time::from_secs(t.preview_at.unwrap_or(t.duration * 0.6));
        let g = resolve_frame(&p, seq, time).unwrap();

        // Every title: renderer block == measurer block, and how far the old font set was off.
        let mut titles = 0;
        for l in &g.layers {
            let LayerSource::Title { title, .. } = &l.source else { continue };
            titles += 1;
            let got = r.text_block_size(title, w, h).unwrap_or_else(|| panic!("{id}: {:?} has no glyphs", title.text));
            let want = fonts::FontMeasure::shared().with(|fs| measured(fs, title, w)).unwrap();
            let old = measured(&mut old_fs, title, w);
            eprintln!(
                "{id}: {:?} in {:?} {}: renderer {:.1} x {:.1}, measurer {:.1} x {:.1}, old renderer fonts {}",
                title.text,
                title.style.font,
                title.style.weight,
                got[0],
                got[1],
                want[0],
                want[1],
                old.map(|o| format!("{:.1} x {:.1}", o[0], o[1])).unwrap_or("-".into())
            );
            assert!((got[0] - want[0]).abs() < 0.5 && (got[1] - want[1]).abs() < 0.5, "{id}: {:?} renderer {got:?} vs measurer {want:?}", title.text);
            assert!(fonts::has_family(raster.font_system(), &title.style.font) || title.style.font.is_empty(), "{id}: font {:?} not installed", title.style.font);
        }
        assert!(titles >= 2, "{id}: only {titles} titles showing at the preview time");

        // GPU: the stand-in footage as a still under the template, the logos as stills.
        let back = backdrop(backdrop_for(t), w as usize, h as usize);
        let back_px = back.to_rgba8();
        let mut sources = StillSources::default();
        sources.frames.insert(BACKDROP, up.upload(&gpu, &CpuFrame::rgba(w, h, &back_px)).unwrap());
        for l in &g.layers {
            if let LayerSource::Media { media, .. } = &l.source {
                let path = &p.media(*media).unwrap().path;
                let img = image::open(path).unwrap().to_rgba8();
                let f = up.upload(&gpu, &CpuFrame::rgba(img.width(), img.height(), img.as_raw())).unwrap();
                sources.frames.insert(*media, f);
            }
        }
        let mut gg = g.clone();
        gg.layers.insert(
            0,
            Layer {
                item: ItemId(u64::MAX - 7),
                track: TrackId(u64::MAX - 7),
                local: Time::ZERO,
                duration: Time::from_secs(t.duration),
                source: LayerSource::Media { media: BACKDROP, time: Time::ZERO, blend: FrameBlend::Nearest, rate: 1.0 },
                effects: Vec::new(),
            },
        );
        let frame = r.render(&gg, &sources, w, h, 1.0).unwrap();
        let gpu_px = r.read_rgba8(&frame).unwrap();
        r.recycle(frame);
        save_png(out_dir.join(format!("{id} GPU.png")), w, h, &gpu_px).unwrap();

        // CPU rasterizer, same frame, same footage, same size.
        let cpu = raster.render(&p, &g, &back);
        let cpu_px = cpu.to_rgba8();
        let full = diff(&gpu_px, &cpu_px);

        // Both at thumbnail size against the committed thumbnail.
        let gpu_half = rgba_to_img(w, h, &gpu_px).downscale(w as usize / 2, h as usize / 2);
        let cpu_half = cpu.downscale(w as usize / 2, h as usize / 2);
        let thumb_path = repo().join(format!("assets/templates/previews/{id}.png"));
        let thumb = Img::load_png(thumb_path.to_str().unwrap()).unwrap();
        assert_eq!((thumb.w, thumb.h), (540, 960));
        let thumb_px = thumb.to_rgba8();
        let vs_thumb = diff(&gpu_half.to_rgba8(), &thumb_px);
        let cpu_vs_thumb = diff(&cpu_half.to_rgba8(), &thumb_px);
        eprintln!(
            "{id}: GPU vs CPU raster 1080x1920: mean {:.2}, p99 {}, {:.2}% off by more than 8 | GPU vs thumbnail: mean {:.2}, p99 {}, {:.2}% | CPU vs thumbnail: mean {:.2}, p99 {}",
            full.mean, full.p99, full.over8, vs_thumb.mean, vs_thumb.p99, vs_thumb.over8, cpu_vs_thumb.mean, cpu_vs_thumb.p99
        );

        // Sheet: thumbnail | GPU | CPU on top, |GPU - CPU| x4 below the GPU.
        let mut sheet = Img::solid(540 * 3 + 40, 960 * 2 + 30, Rgba::rgb(0.06, 0.06, 0.07));
        sheet.blit(&thumb, 10, 10);
        sheet.blit(&gpu_half, 560, 10);
        sheet.blit(&cpu_half, 1110, 10);
        let dpx: Vec<u8> = gpu_half.to_rgba8().chunks(4).zip(cpu_half.to_rgba8().chunks(4)).flat_map(|(a, b)| [0, 1, 2].map(|c| ((a[c] as i32 - b[c] as i32).unsigned_abs() * 4).min(255) as u8).into_iter().chain([255])).collect();
        sheet.blit(&rgba_to_img(540, 960, &dpx), 560, 980);
        sheet.save_png(&out_dir.join(format!("{id} Sheet.png"))).unwrap();

        // The GPU draws what the rasterizer draws: text in the same place at the same size,
        // shapes, logos and footage alike.
        assert!(full.mean < 1.0 && full.over8 < 1.0, "{id}: GPU vs CPU rasterizer mean {} ({}% over 8)", full.mean, full.over8);
        // The thumbnail was drawn with Baron's logo; without it only the above holds.
        if t.category == "mustangs" && !Path::new(MUSTANGS_LOGO).is_file() {
            eprintln!("{id}: {MUSTANGS_LOGO} missing, not comparing with the committed thumbnail");
            continue;
        }
        // The rasterizer reproduces the thumbnail (same code, same fonts), and the GPU lands
        // on it.
        assert!(cpu_vs_thumb.mean < 0.5, "{id}: the CPU rasterizer no longer makes the committed thumbnail");
        assert!(vs_thumb.mean < 3.0 && vs_thumb.over8 < 3.0, "{id}: GPU vs thumbnail mean {} ({}% over 8)", vs_thumb.mean, vs_thumb.over8);
    }
}
