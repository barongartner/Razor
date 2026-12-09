//! Every panel docked in one window over a demo project built from the generated test media in
//! F:\Space\Razor\TestMedia\panels (real files, real transcript from the helper's Whisper).
//! The hooks other crates will provide (frames, scopes, meters, export queue, Claude) are demo
//! stand-ins here so the populated states can be seen; set RAZOR_DEMO_HOOKS=0 to see the
//! honest "not connected" states the real app shows until they're wired.
//!
//! Env:
//! - RAZOR_PAGE=edit|title|color|audio|ai|export picks the layout (buttons at the top too).
//! - RAZOR_SHOT=<png> saves a screenshot after the UI settles and exits.
//! - RAZOR_INPUT="12:click:x,y;14:dclick:x,y;16:drag:x,y,x2,y2;18:key:Delete" injects input
//!   at those frame numbers (used to check interactions in screenshots).

#![allow(dead_code)]

#[path = "../src/ctx.rs"]
mod ctx;
#[path = "../src/dialogs/stub.rs"]
mod dialogs;
#[path = "../src/icons.rs"]
mod icons;
#[path = "../src/panel.rs"]
mod panel;
#[path = "../src/panels/mod.rs"]
mod panels;
// The creative tools the Inspector and the panel list pull in, with stand-ins for the shell
// pieces they use.
#[path = "../src/creative/mod.rs"]
mod creative;
#[path = "../src/theme.rs"]
mod theme;
#[path = "../src/monitors"]
mod monitors {
    #[path = "overlay.rs"]
    pub mod overlay;
}
mod shell {
    pub mod pages {
        pub const INSPECTOR: &str = "Inspector";
    }
    /// Razor's own folders; the example has no Razor root, so exports use the user's default.
    pub mod paths {
        pub fn exports_dir() -> Option<std::path::PathBuf> {
            None
        }
    }
}
/// `AppCtx::compare` belongs to the shell's program monitor; the panels never touch it.
#[path = "../src/gaps"]
mod gaps {
    #[path = "audio_clip.rs"]
    pub mod audio_clip;
    pub mod compare {
        #[derive(Default)]
        pub struct Compare;
    }
    /// Auto Color and Match Color need the shell's GPU worker; here the buttons only say so.
    pub mod grade {
        use crate::ctx::AppCtx;
        use razor_core::ItemId;
        pub fn targets(cx: &AppCtx) -> Vec<ItemId> {
            cx.selection.items.clone().into_iter().collect()
        }
        pub fn auto_color(cx: &mut AppCtx) -> bool {
            cx.status("Auto Color needs the app's GPU worker");
            false
        }
        pub fn match_color(cx: &mut AppCtx, _r: razor_color::auto::Reference) -> bool {
            auto_color(cx)
        }
        pub fn match_all(cx: &mut AppCtx) -> bool {
            auto_color(cx)
        }
    }
}
mod wire {
    pub fn cache_dir(_: &razor_core::Project) -> std::path::PathBuf {
        std::env::temp_dir().join("razor-panels-example")
    }
}

use ctx::AppCtx;
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use panel::Panel;
use panels::hooks::*;
use razor_core::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const MEDIA_DIR: &str = r"F:\Space\Razor\TestMedia\panels";

fn secs(s: f64) -> Time {
    Time::from_secs(s)
}

// ------------------------------------------------------------------------------------------
// Demo project

struct Ids {
    interview_v: ItemId,
    title: ItemId,
    shape: ItemId,
    skate_v: ItemId,
    multicam: ItemId,
    interview_media: MediaId,
    scale_fx: EffectId,
}

#[allow(clippy::too_many_arguments)]
fn add_media(p: &mut Project, file: &str, kind: MediaKind, dur: f64, video: Option<(u32, u32, Rate, i32, &str, &str, u8)>, audio: Option<(u32, u16)>, bin: Option<BinId>) -> MediaId {
    let id: MediaId = p.alloc();
    let path = Path::new(MEDIA_DIR).join(file);
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    p.media.push(MediaItem {
        id,
        path: path.to_string_lossy().into_owned(),
        name: Path::new(file).file_stem().unwrap().to_string_lossy().into_owned(),
        bin,
        info: MediaInfo {
            kind,
            duration: if kind == MediaKind::Image { Time::MAX } else { secs(dur) },
            video: video.map(|(w, h, rate, rotation, codec, pix, bits)| VideoInfo {
                width: w,
                height: h,
                rate,
                rotation,
                codec: codec.into(),
                pix_fmt: pix.into(),
                bit_depth: bits,
                color_transfer: if bits == 10 { "bt709".into() } else { String::new() },
                ..Default::default()
            }),
            audio: audio.map(|(sr, ch)| vec![AudioInfo { stream_index: 1, sample_rate: sr, channels: ch, codec: if file.ends_with(".wav") { "pcm_s16le".into() } else { "aac".into() } }]).unwrap_or_default(),
            container: Path::new(file).extension().unwrap().to_string_lossy().into_owned(),
            creation_time: None,
            timecode: None,
            file_size: size,
        },
        proxy: None,
        label: Label::None,
        rating: Rating::None,
        notes: String::new(),
        analysis: Default::default(),
        offline: !path.exists(),
        markers: vec![],
        audio_role: None,
    });
    id
}

fn build(cx: &mut AppCtx, words: &[Word]) -> Ids {
    let seq = cx.seq;
    let mut media = Vec::new();
    cx.edit("Import 8 files", |p| {
        p.name = "Mustangs Game 3".into();
        let footage = p.add_bin("Footage", None)?;
        let cams = p.add_bin("Game Cams", Some(footage))?;
        let audio = p.add_bin("Audio", None)?;
        let gfx = p.add_bin("Graphics", None)?;
        let v = |w, h, r, rot, c: &'static str| Some((w, h, r, rot, c, "yuv420p", 8u8));
        media.push(add_media(p, "Interview.mp4", MediaKind::Video, 21.4, v(1080, 1920, Rate::FPS_30, 0, "h264"), Some((48000, 1)), Some(footage)));
        media.push(add_media(p, "Warmup Skate.mp4", MediaKind::Video, 12.0, v(1920, 1080, Rate::FPS_30, 0, "h264"), Some((44100, 1)), Some(footage)));
        media.push(add_media(p, "iPhone Celly.mov", MediaKind::Video, 5.0, Some((1920, 1080, Rate::FPS_60, 90, "hevc", "yuv420p10le", 10)), Some((44100, 1)), Some(footage)));
        media.push(add_media(p, "Bars And Tone.mp4", MediaKind::Video, 8.0, v(1920, 1080, Rate::FPS_29_97, 0, "h264"), Some((44100, 1)), Some(footage)));
        media.push(add_media(p, "Bench Cam.mp4", MediaKind::Video, 10.0, v(1920, 1080, Rate::FPS_30, 0, "h264"), Some((44100, 1)), Some(cams)));
        media.push(add_media(p, "Stands Cam.mp4", MediaKind::Video, 10.0, v(1920, 1080, Rate::FPS_30, 0, "h264"), Some((44100, 1)), Some(cams)));
        media.push(add_media(p, "Goal Horn.wav", MediaKind::Audio, 3.0, None, Some((44100, 1)), Some(audio)));
        media.push(add_media(p, "Team Logo.png", MediaKind::Image, 0.0, Some((1080, 1080, Rate::FPS_30, 0, "png", "rgb24", 8)), None, Some(gfx)));
        p.add_smart_bin("Celly", SmartRule::Text { query: "celly".into() });
        Ok(())
    });
    let [interview, skate, celly, _bars, bench, stands, horn, _logo] = media[..] else { panic!() };
    cx.edit("Label and rate", |p| {
        p.set_media_label(&[interview], Label::Green)?;
        p.set_media_label(&[skate], Label::Blue)?;
        p.set_media_label(&[celly], Label::Orange)?;
        p.set_media_rating(&[skate, celly], Rating::Favorite)?;
        p.set_media_rating(&[horn], Rating::Reject)?;
        p.set_media_notes(interview, "Post-game, Dale's breakout goal. Use 0:02 to 0:09.")?;
        let m = p.media_mut(interview).unwrap();
        m.analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: "transcript.json".into(), status: JobStatus::Done, error: None });
        m.analysis.insert(AnalysisKind::Silences, AnalysisEntry { path: "silences.json".into(), status: JobStatus::Done, error: None });
        m.proxy = Some(Proxy { path: "Interview proxy.mp4".into(), width: 540, height: 960, status: JobStatus::Done });
        let c = p.media_mut(celly).unwrap();
        c.proxy = Some(Proxy { path: "celly proxy.mp4".into(), width: 960, height: 540, status: JobStatus::Running });
        c.analysis.insert(AnalysisKind::Transcript, AnalysisEntry { path: String::new(), status: JobStatus::Pending, error: None });
        p.media_mut(skate).unwrap().analysis.insert(AnalysisKind::Scenes, AnalysisEntry { path: String::new(), status: JobStatus::Failed, error: Some("helper offline".into()) });
        Ok(())
    });

    let (v1, v2, a1, a2) = {
        let s = cx.sequence();
        (s.video_tracks[0].id, s.video_tracks[1].id, s.audio_tracks[0].id, s.audio_tracks[1].id)
    };
    let ids = cx
        .edit("Add clips", |p| {
            let a = p.add_clip(seq, interview, Some(TimeRange::new(Time::ZERO, secs(12.0))), Time::ZERO, Some(v1), Some(a1), ops::PlaceMode::Overwrite)?;
            let b = p.add_clip(seq, skate, Some(TimeRange::new(secs(2.0), secs(8.0))), secs(12.0), Some(v1), Some(a2), ops::PlaceMode::Overwrite)?;
            p.add_clip(seq, interview, Some(TimeRange::new(secs(13.0), secs(19.0))), secs(18.0), Some(v1), Some(a1), ops::PlaceMode::Overwrite)?;
            p.add_clip(seq, horn, None, secs(6.0), None, Some(a2), ops::PlaceMode::Overwrite)?;
            p.add_transition(seq, v1, secs(12.0), "razor.transition.cross_dissolve", secs(1.0), TransitionAlign::Center)?;
            Ok((a[0], b[0]))
        })
        .unwrap();
    let (interview_v, skate_v) = ids;
    let title = cx
        .edit("Add title", |p| {
            let it = Item {
                id: p.alloc(),
                name: "TOP SHELF".into(),
                start: secs(3.0),
                duration: secs(4.0),
                kind: ItemKind::Title(Title {
                    text: "TOP SHELF".into(),
                    style: TextStyle { size: 120.0, weight: 900, stroke: Some((Rgba::BLACK, 8.0)), shadow: Some(Shadow { color: Rgba { a: 0.6, ..Rgba::BLACK }, offset: [4.0, 6.0], blur: 12.0 }), uppercase: true, ..TextStyle::default() },
                    position: [0.5, 0.3],
                    max_width: 0.9,
                    anim_in: TextAnim::Pop,
                    anim_out: TextAnim::Fade,
                    anim_duration: Time::from_millis(300),
                }),
                effects: p.intrinsic_effects(true, false),
                enabled: true,
                link: None,
                group: None,
                label: Label::Purple,
                markers: vec![],
            };
            p.place_item(seq, v2, it, ops::PlaceMode::Overwrite)
        })
        .unwrap();
    let shape = cx
        .edit("Add shape", |p| {
            let it = Item {
                id: p.alloc(),
                name: "Lower Third Bar".into(),
                start: secs(8.0),
                duration: secs(3.0),
                kind: ItemKind::Shape(Shape { kind: ShapeKind::Rect { corner_radius: 18.0 }, rect: [0.08, 0.78, 0.84, 0.08], fill: Some(Rgba::rgb(0.1, 0.25, 0.7)), stroke: None }),
                effects: p.intrinsic_effects(true, false),
                enabled: true,
                link: None,
                group: None,
                label: Label::None,
                markers: vec![],
            };
            p.place_item(seq, v2, it, ops::PlaceMode::Overwrite)
        })
        .unwrap();

    // Keyframes and effects on the interview clip.
    let (op, tf) = {
        let it = cx.sequence().item(interview_v).unwrap();
        (it.effect("razor.opacity").unwrap().id, it.effect("razor.transform").unwrap().id)
    };
    cx.edit("Fade in", |p| {
        p.set_keyframe(seq, interview_v, op, "opacity", Time::ZERO, Value::Float(0.0), Interp::EaseOut)?;
        p.set_keyframe(seq, interview_v, op, "opacity", secs(1.0), Value::Float(100.0), Interp::Linear)
    });
    cx.edit("Punch in", |p| {
        p.set_keyframe(seq, interview_v, tf, "scale", secs(2.0), Value::Float(100.0), Interp::Bezier { x1: 0.3, y1: 0.0, x2: 0.2, y2: 1.0 })?;
        p.set_keyframe(seq, interview_v, tf, "scale", secs(4.0), Value::Float(118.0), Interp::EaseInOut)?;
        p.set_keyframe(seq, interview_v, tf, "scale", secs(7.0), Value::Float(108.0), Interp::Linear)
    });
    for kind in ["razor.color.basic", "razor.color.wheels", "razor.color.curves", "razor.color.hue_curves", "razor.color.lut", "razor.color.creative"] {
        if registry::get(kind).is_some() {
            cx.edit("Add color", |p| p.add_effect(seq, interview_v, kind, None).map(|_| ()));
        }
    }
    // A graded look so the color panels have something to show.
    let fx: Vec<(EffectId, String)> = cx.sequence().item(interview_v).unwrap().effects.iter().map(|e| (e.id, e.kind.clone())).collect();
    for (id, kind) in fx {
        let set = |cx: &mut AppCtx, name: &str, v: Value| {
            cx.edit("Grade", |p| p.set_param_full(seq, interview_v, id, name, Param::new(v)));
        };
        match kind.as_str() {
            "razor.color.basic" => {
                set(cx, "exposure", Value::Float(0.3));
                set(cx, "contrast", Value::Float(18.0));
                set(cx, "temperature", Value::Float(-12.0));
            }
            "razor.color.wheels" => {
                set(cx, "lift", Value::Vec2([0.18, -0.12]));
                set(cx, "lift_luma", Value::Float(-0.04));
                set(cx, "gain", Value::Vec2([-0.1, 0.16]));
                set(cx, "gamma_luma", Value::Float(0.08));
            }
            "razor.color.curves" => set(cx, "master", Value::Curve(Curve { points: vec![[0.0, 0.0], [0.25, 0.19], [0.75, 0.82], [1.0, 1.0]], periodic: false })),
            "razor.color.hue_curves" => set(cx, "hue_sat", Value::Curve(Curve { points: vec![[0.0, 0.5], [0.33, 0.25], [0.6, 0.62], [1.0, 0.5]], periodic: true })),
            _ => {}
        }
    }
    cx.edit("Add Gaussian Blur", |p| p.add_effect(seq, skate_v, "razor.blur.gaussian", None).map(|_| ()));

    // Multicam on V3.
    let multicam = cx
        .edit("Add multicam", |p| {
            let mc: MulticamId = p.alloc();
            p.multicams.push(Multicam {
                id: mc,
                name: "Game 3 Cams".into(),
                angles: vec![Angle { name: "Bench".into(), media: bench, offset: Time::ZERO }, Angle { name: "Stands".into(), media: stands, offset: secs(0.4) }, Angle { name: "Phone".into(), media: celly, offset: Time::ZERO }, Angle { name: "Wide".into(), media: skate, offset: secs(1.0) }],
                duration: secs(10.0),
            });
            let v3 = p.add_track(seq, TrackKind::Video, None)?;
            let it = Item {
                id: p.alloc(),
                name: "Game 3 Cams".into(),
                start: secs(24.0),
                duration: secs(8.0),
                kind: ItemKind::Multicam { multicam: mc, source_in: Time::ZERO, angle: 1, audio_angle: None },
                effects: p.intrinsic_effects(true, false),
                enabled: true,
                link: None,
                group: None,
                label: Label::None,
                markers: vec![],
            };
            p.place_item(seq, v3, it, ops::PlaceMode::Overwrite)
        })
        .unwrap();

    cx.edit("Add markers", |p| {
        p.add_marker(seq, secs(1.3), "Breakout starts", MarkerKind::Chapter, Label::Blue)?;
        let g = p.add_marker(seq, secs(6.5), "Goal", MarkerKind::Standard, Label::Red)?;
        p.update_marker(seq, g, |m| m.note = "Horn hits here".into())?;
        p.add_marker(seq, secs(12.0), "Fix audio pop", MarkerKind::Todo, Label::Yellow)?;
        for (i, t) in [16.0, 16.5, 17.0, 17.5].iter().enumerate() {
            p.add_marker(seq, secs(*t), &format!("Beat {}", i + 1), MarkerKind::Beat, Label::Gray)?;
        }
        Ok(())
    });
    cx.edit("Track mix", |p| {
        p.update_track(seq, a1, |t| {
            t.volume_db = -2.5;
            t.name = "Dialogue".into();
        })?;
        let gate = p.new_effect("razor.audio.gain").unwrap();
        p.update_track(seq, a1, |t| t.effects.push(gate))?;
        p.update_track(seq, a2, |t| {
            t.volume_db = -9.0;
            t.pan = -0.3;
            t.name = "Music".into();
        })?;
        p.add_track(seq, TrackKind::Audio, None)?;
        p.set_master_volume(seq, -1.0)
    });
    // A real AI-labeled step (Claude tightening a pause), so Undo AI Turn has something.
    cx.edit("Ask AI: cut the dead air", |p| p.ripple_delete_range(seq, TimeRange::new(secs(29.0), secs(29.6)), &[]));

    // Captions from the real transcript, placed where the interview sits.
    cx.edit("Generate captions", |p| {
        let mut cues = Vec::new();
        let mut cur: Vec<&Word> = Vec::new();
        for w in words.iter().filter(|w| w.end <= secs(12.0)) {
            if let Some(l) = cur.last() {
                if w.start - l.end > secs(0.5) || cur.len() >= 4 {
                    cues.push(std::mem::take(&mut cur));
                }
            }
            cur.push(w);
        }
        cues.push(cur);
        let mut t = CaptionTrack {
            id: p.alloc(),
            name: "Captions 1".into(),
            language: "en".into(),
            style: TextStyle { size: 64.0, weight: 800, stroke: Some((Rgba::BLACK, 6.0)), ..TextStyle::default() },
            look: CaptionLook::Highlight,
            highlight: Some(Rgba::rgb(1.0, 0.84, 0.2)),
            position: [0.5, 0.72],
            cues: vec![],
            burn_in: true,
            enabled: true,
        };
        for c in cues.into_iter().filter(|c| !c.is_empty()) {
            t.cues.push(Cue {
                id: p.alloc(),
                start: c[0].start,
                end: c[c.len() - 1].end,
                text: c.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
                words: c.iter().map(|w| (*w).clone()).collect(),
            });
        }
        p.seq_mut(seq)?.captions.push(t);
        Ok(())
    });
    Ids { interview_v, title, shape, skate_v, multicam, interview_media: interview, scale_fx: tf }
}

fn load_words() -> Vec<Word> {
    let path = Path::new(MEDIA_DIR).join("whisper").join("words.json");
    let Ok(s) = std::fs::read_to_string(&path) else { return Vec::new() };
    let raw: Vec<(f64, f64, String)> = serde_json::from_str(&s).unwrap_or_default();
    raw.into_iter().map(|(a, b, t)| Word { start: secs(a), end: secs(b.max(a + 0.05)), text: t }).collect()
}

// ------------------------------------------------------------------------------------------
// Demo hooks

fn load_ppm(path: &Path) -> Option<ColorImage> {
    let data = std::fs::read(path).ok()?;
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while data.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        let s = i;
        while !data.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        fields.push(std::str::from_utf8(&data[s..i]).ok()?.to_string());
    }
    i += 1;
    if fields[0] != "P6" {
        return None;
    }
    let (w, h): (usize, usize) = (fields[1].parse().ok()?, fields[2].parse().ok()?);
    let rgb = data.get(i..i + w * h * 3)?;
    Some(ColorImage::from_rgb([w, h], rgb))
}

struct DemoFrames {
    tex: HashMap<MediaId, (TextureHandle, [u32; 2])>,
}

impl DemoFrames {
    fn new(ctx: &egui::Context, p: &Project) -> DemoFrames {
        let mut tex = HashMap::new();
        for m in &p.media {
            let f = Path::new(MEDIA_DIR).join("thumbs").join(format!("{}.ppm", m.name));
            if let Some(img) = load_ppm(&f) {
                let size = [img.resolution()[0] as u32, img.resolution()[1] as u32];
                tex.insert(m.id, (ctx.load_texture(m.name.clone(), img, TextureOptions::LINEAR), size));
            }
        }
        DemoFrames { tex }
    }
}

impl FrameSource for DemoFrames {
    fn picture(&self, media: MediaId, _at: Time, _w: u32) -> Picture {
        match self.tex.get(&media) {
            Some((t, size)) => Picture::Ready { texture: t.id(), size: *size },
            None => Picture::Unavailable,
        }
    }
}

/// Real scopes of a real frame (SMPTE bars from the test media), computed on the CPU.
struct DemoScopes {
    tex: HashMap<ScopeKind, (TextureHandle, [u32; 2])>,
}

impl DemoScopes {
    fn new(ctx: &egui::Context) -> DemoScopes {
        let mut tex = HashMap::new();
        if let Some(img) = load_ppm(&Path::new(MEDIA_DIR).join("thumbs").join("scope_frame.ppm")) {
            let [w, h] = img.resolution();
            let px = |x: usize, y: usize| img.pixels()[y * w + x];
            let luma = |c: Color32| 0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32;
            let tone = |n: u32, max: u32, col: [f32; 3]| {
                let k = ((n as f32).ln_1p() / (max as f32).ln_1p()).clamp(0.0, 1.0);
                Color32::from_rgb((col[0] * k * 255.0) as u8, (col[1] * k * 255.0) as u8, (col[2] * k * 255.0) as u8)
            };
            // Waveform.
            let (ww, wh) = (w, 256);
            let mut bins = vec![0u32; ww * wh];
            for y in 0..h {
                for x in 0..w {
                    let l = luma(px(x, y)).round() as usize;
                    bins[(255 - l.min(255)) * ww + x] += 1;
                }
            }
            let max = *bins.iter().max().unwrap_or(&1);
            let wf = ColorImage::new([ww, wh], bins.iter().map(|&n| tone(n, max, [0.55, 1.0, 0.6])).collect());
            // Parade.
            let third = w / 3;
            let mut pb = vec![[0u32; 3]; w * 256];
            for y in 0..h {
                for x in 0..w {
                    let c = px(x, y);
                    let xs = x / 3;
                    for (ch, v) in [c.r(), c.g(), c.b()].iter().enumerate() {
                        pb[(255 - *v as usize) * w + ch * third + xs][ch] += 1;
                    }
                }
            }
            let pmax = pb.iter().flat_map(|a| a.iter()).copied().max().unwrap_or(1);
            let parade = ColorImage::new([w, 256], pb.iter().map(|a| {
                let ch = a.iter().position(|&n| n > 0).unwrap_or(0);
                let n = a[ch];
                tone(n, pmax, [[1.0, 0.35, 0.35], [0.35, 1.0, 0.35], [0.4, 0.55, 1.0]][ch])
            }).collect());
            // Vectorscope.
            let vs = 256;
            let mut vb = vec![0u32; vs * vs];
            for y in 0..h {
                for x in 0..w {
                    let c = px(x, y);
                    let (r, g, b) = (c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0);
                    let yy = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    let cb = (b - yy) / 1.8556;
                    let cr = (r - yy) / 1.5748;
                    let vx = ((cb + 0.5) * (vs - 1) as f32) as usize;
                    let vy = ((0.5 - cr) * (vs - 1) as f32) as usize;
                    vb[vy.min(vs - 1) * vs + vx.min(vs - 1)] += 1;
                }
            }
            let vmax = *vb.iter().max().unwrap_or(&1);
            let mut vpix: Vec<Color32> = vb.iter().map(|&n| tone(n, vmax, [0.8, 1.0, 0.8])).collect();
            for i in 0..vs {
                vpix[vs / 2 * vs + i] = Color32::from_gray(60);
                vpix[i * vs + vs / 2] = Color32::from_gray(60);
            }
            let vec_img = ColorImage::new([vs, vs], vpix);
            // Histogram.
            let mut hb = [[0u32; 256]; 3];
            for c in img.pixels() {
                hb[0][c.r() as usize] += 1;
                hb[1][c.g() as usize] += 1;
                hb[2][c.b() as usize] += 1;
            }
            let hmax = hb.iter().flat_map(|a| a.iter()).copied().max().unwrap_or(1) as f32;
            let hh = 160;
            let mut hpix = vec![Color32::BLACK; 256 * hh];
            for x in 0..256 {
                for (ch, col) in [(0, [255u8, 70, 70]), (1, [70, 230, 90]), (2, [80, 120, 255])] {
                    let top = ((hb[ch][x] as f32 / hmax).sqrt() * (hh - 1) as f32) as usize;
                    for y in (hh - top)..hh {
                        let o = hpix[y * 256 + x];
                        hpix[y * 256 + x] = Color32::from_rgb(o.r().saturating_add(col[0] / 2), o.g().saturating_add(col[1] / 2), o.b().saturating_add(col[2] / 2));
                    }
                }
            }
            let hist = ColorImage::new([256, hh], hpix);
            for (k, im) in [(ScopeKind::Waveform, wf), (ScopeKind::Parade, parade), (ScopeKind::Vectorscope, vec_img), (ScopeKind::Histogram, hist)] {
                let size = [im.resolution()[0] as u32, im.resolution()[1] as u32];
                tex.insert(k, (ctx.load_texture(format!("scope {k:?}"), im, TextureOptions::LINEAR), size));
            }
        }
        DemoScopes { tex }
    }
}

impl ScopeSource for DemoScopes {
    fn scope(&self, kind: ScopeKind, _size: [u32; 2]) -> Picture {
        self.tex.get(&kind).map(|(t, s)| Picture::Ready { texture: t.id(), size: *s }).unwrap_or(Picture::Unavailable)
    }
}

/// Fixed levels so the mixer has something to draw.
struct DemoMeters {
    tracks: Vec<(TrackId, Meter)>,
}

impl MeterSource for DemoMeters {
    fn track(&self, track: TrackId) -> Option<Meter> {
        self.tracks.iter().find(|t| t.0 == track).map(|t| t.1)
    }
    fn master(&self) -> Option<Meter> {
        Some(Meter { peak_db: [-8.2, -9.1], hold_db: [-4.9, -5.6], clipped: false })
    }
    fn loudness(&self) -> Option<Loudness> {
        Some(Loudness { momentary: -12.8, short_term: -13.9, integrated: -14.2, range: 5.3, true_peak: -1.4 })
    }
    fn reset(&mut self) {}
}

struct DemoExport {
    presets: Vec<ExportPreset>,
    jobs: Vec<ExportJob>,
}

impl DemoExport {
    fn new() -> DemoExport {
        DemoExport {
            presets: razor_export::preset::builtin().iter().map(ExportPreset::new).collect(),
            jobs: vec![
                ExportJob { id: 1, name: "Warmup Teaser.mp4".into(), output: r"C:\Users\Baron\Videos\NEW\Warmup Teaser.mp4".into(), location: ExportWhere::Helper, state: JobState::Done, summary: "H.264 1080x1920 30 fps CRF 19, AAC 320k 48 kHz, MP4".into(), verify: true },
                ExportJob { id: 2, name: "Game 3 Reel.mp4".into(), output: r"C:\Users\Baron\Videos\NEW\Game 3 Reel.mp4".into(), location: ExportWhere::Helper, state: JobState::Running { progress: 0.42, eta_secs: Some(95.0) }, summary: "H.264 1080x1920 30 fps CRF 19, AAC 320k 48 kHz, MP4".into(), verify: true },
                ExportJob { id: 3, name: "Game 3 Master.mov".into(), output: r"C:\Users\Baron\Videos\NEW\Game 3 Master.mov".into(), location: ExportWhere::Local, state: JobState::Queued, summary: "Apple ProRes 1920x1080 30 fps 422 HQ 10-bit, PCM 24-bit, MOV".into(), verify: true },
            ],
        }
    }
}

impl ExportQueue for DemoExport {
    fn presets(&self) -> &[ExportPreset] {
        &self.presets
    }
    fn add(&mut self, _project: &Project, req: ExportRequest) -> Result<u64, String> {
        let id = self.jobs.len() as u64 + 1;
        self.jobs.push(ExportJob { id, name: req.output.file_name().unwrap_or_default().to_string_lossy().into_owned(), output: req.output, location: req.location, state: JobState::Queued, summary: req.summary, verify: req.verify });
        Ok(id)
    }
    fn jobs(&self) -> &[ExportJob] {
        &self.jobs
    }
    fn cancel(&mut self, job: u64) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
            j.state = JobState::Cancelled;
        }
    }
    fn clear_finished(&mut self) {
        self.jobs.retain(|j| matches!(j.state, JobState::Queued | JobState::Running { .. }));
    }
}

/// Replays a recorded conversation, the last reply still streaming.
struct DemoAi {
    script: Vec<AiEvent>,
    sent: usize,
    running: bool,
}

impl DemoAi {
    fn new() -> DemoAi {
        let tool = |id: &str, s: &str, d: &str| AiEvent::ToolCall { id: id.into(), summary: s.into(), detail: d.into() };
        let res = |id: &str, d: &str| AiEvent::ToolResult { id: id.into(), ok: true, detail: d.into() };
        DemoAi {
            script: vec![
                AiEvent::UserText("cut the dead air".into()),
                AiEvent::TextDelta("Checking the silences on the dialogue track first.".into()),
                tool("t1", "find_silences  Interview  min 0.4 s", "{\n  \"media\": \"m2\",\n  \"min_duration\": 0.4,\n  \"threshold_db\": -38\n}"),
                res("t1", "3 silences: 3.82-4.56, 4.96-5.70, 8.02-8.50"),
                tool("t2", "ripple_delete  00:00:29:00 to 00:00:29:18", "{\n  \"start\": 29.0,\n  \"end\": 29.6,\n  \"tracks\": \"all\"\n}"),
                res("t2", "ok, sequence is now 31.4 s"),
                AiEvent::TextDelta("\n\nCut the long pause before the second interview clip (0.6 s). The shorter gaps inside the answer read as natural breaths, so I left them.".into()),
                AiEvent::Done,
                AiEvent::UserText("put a title at the start that says TOP SHELF".into()),
                tool("t3", "add_text  \"TOP SHELF\"  V2  00:00:03:00 for 4 s", "{\n  \"text\": \"TOP SHELF\",\n  \"track\": \"V2\",\n  \"start\": 3.0,\n  \"duration\": 4.0,\n  \"anim_in\": \"pop\"\n}"),
                res("t3", "item c31"),
                AiEvent::TextDelta("Added TOP SHELF on V2 at 0:03 with a pop in and a fade out. Want it bigger, or ".into()),
            ],
            sent: 0,
            running: true,
        }
    }
}

impl AiChat for DemoAi {
    fn send(&mut self, prompt: &str) {
        self.script.push(AiEvent::TextDelta(format!("(demo) got \"{prompt}\"")));
        self.script.push(AiEvent::Done);
        self.running = false;
    }
    fn poll(&mut self, out: &mut Vec<AiEvent>) {
        out.extend(self.script.drain(self.sent..));
        self.sent = 0;
    }
    fn stop(&mut self) {
        self.running = false;
    }
    fn running(&self) -> bool {
        self.running
    }
    fn model(&self) -> &str {
        "claude-opus-5-5"
    }
    fn session(&self) -> Option<&str> {
        Some("7f3a92c1d4e8")
    }
    fn new_session(&mut self) {}
}

struct DemoTranscripts {
    media: MediaId,
    words: Vec<Word>,
}

impl TranscriptSource for DemoTranscripts {
    fn words(&mut self, media: MediaId) -> TranscriptState<'_> {
        if media == self.media && !self.words.is_empty() { TranscriptState::Ready(&self.words) } else { TranscriptState::Missing }
    }
    fn generation(&self) -> u64 {
        1
    }
}

struct DemoFonts(Vec<String>);

impl FontList for DemoFonts {
    fn families(&self) -> &[String] {
        &self.0
    }
}

// ------------------------------------------------------------------------------------------
// Theme (a stand-in for the shell's theme.rs, so screenshots look like the app)

fn theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    let bg = Color32::from_rgb(28, 29, 32);
    v.panel_fill = bg;
    v.window_fill = Color32::from_rgb(34, 35, 39);
    v.extreme_bg_color = Color32::from_rgb(18, 19, 21);
    v.faint_bg_color = Color32::from_rgb(32, 33, 37);
    v.override_text_color = None;
    v.widgets.noninteractive.bg_fill = Color32::from_rgb(33, 34, 38);
    v.widgets.noninteractive.weak_bg_fill = Color32::from_rgb(33, 34, 38);
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(48, 50, 55));
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(200, 202, 207));
    v.widgets.inactive.bg_fill = Color32::from_rgb(44, 46, 51);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(44, 46, 51);
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(210, 212, 217));
    v.widgets.hovered.bg_fill = Color32::from_rgb(56, 59, 66);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(48, 51, 57);
    v.widgets.active.bg_fill = Color32::from_rgb(64, 132, 255);
    v.selection.bg_fill = Color32::from_rgb(46, 98, 196);
    v.selection.stroke = egui::Stroke::new(1.0, Color32::WHITE);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = egui::CornerRadius::same(3);
    }
    v.window_corner_radius = egui::CornerRadius::same(4);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| s.visuals = v.clone());
    ctx.all_styles_mut(|s| {
        use egui::{FontFamily, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Small, FontId::new(10.5, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(12.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Heading, FontId::new(15.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(11.5, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(5.0, 4.0);
        s.spacing.button_padding = egui::vec2(6.0, 2.0);
        s.spacing.interact_size = egui::vec2(32.0, 18.0);
    });
}

// ------------------------------------------------------------------------------------------
// App

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Page {
    Edit,
    Title,
    Color,
    Audio,
    Ai,
    Export,
}

impl Page {
    const ALL: [Page; 6] = [Page::Edit, Page::Title, Page::Color, Page::Audio, Page::Ai, Page::Export];
    fn parse(s: &str) -> Page {
        match s {
            "title" => Page::Title,
            "color" => Page::Color,
            "audio" => Page::Audio,
            "ai" => Page::Ai,
            "export" => Page::Export,
            _ => Page::Edit,
        }
    }
}

struct Viewer<'a> {
    panels: &'a mut Vec<Box<dyn Panel>>,
    cx: &'a mut AppCtx,
}

impl egui_dock::TabViewer for Viewer<'_> {
    type Tab = usize;
    fn id(&mut self, tab: &mut usize) -> egui::Id {
        egui::Id::unique(("panel_tab", *tab))
    }
    fn title(&mut self, tab: &mut usize) -> egui::WidgetText {
        self.panels[*tab].title().into()
    }
    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut usize) {
        self.panels[*tab].ui(ui, self.cx);
    }
    fn is_closeable(&self, _tab: &usize) -> bool {
        false
    }
}

struct Demo {
    cx: AppCtx,
    panels: Vec<Box<dyn Panel>>,
    dock: egui_dock::DockState<usize>,
    page: Page,
    ids: Ids,
    frame: u64,
    shot: Option<PathBuf>,
    shot_sent: bool,
    shot_done: Arc<AtomicBool>,
    input: Vec<(u64, String)>,
    status: String,
}

fn idx(panels: &[Box<dyn Panel>], title: &str) -> usize {
    panels.iter().position(|p| p.title() == title).unwrap_or_else(|| panic!("no panel {title}"))
}

fn layout(panels: &[Box<dyn Panel>], page: Page) -> egui_dock::DockState<usize> {
    use egui_dock::{DockState, NodeIndex};
    let t = |n: &str| idx(panels, n);
    let (main, splits): (Vec<usize>, Vec<(u8, f32, Vec<usize>)>) = match page {
        // (direction: 0 right, 1 below, 2 left), fraction, tabs
        Page::Edit => (vec![t("Media")], vec![(0, 0.38, vec![t("Inspector")]), (1, 0.62, vec![t("Effects")])]),
        Page::Title => (vec![t("Inspector")], vec![(0, 0.5, vec![t("Keyframes")]), (1, 0.6, vec![t("History")])]),
        Page::Color => (vec![t("Wheels")], vec![(0, 0.58, vec![t("Scopes")]), (1, 0.52, vec![t("Curves")])]),
        Page::Audio => (vec![t("Audio Mixer")], vec![(0, 0.5, vec![t("Markers")]), (1, 0.5, vec![t("Multicam")])]),
        Page::Ai => (vec![t("Ask AI")], vec![(0, 0.42, vec![t("Transcript")]), (1, 0.5, vec![t("Captions")])]),
        Page::Export => (vec![t("Export")], vec![(0, 0.55, vec![t("Color")]), (1, 0.55, vec![t("Media")])]),
    };
    let mut ds = DockState::new(main);
    let surf = ds.main_surface_mut();
    let [a, b] = surf.split_right(NodeIndex::root(), splits[0].1, splits[0].2.clone());
    let _ = surf.split_below(b, splits[1].1, splits[1].2.clone());
    let _ = a;
    ds
}

impl Demo {
    fn new(cc: &eframe::CreationContext<'_>) -> Demo {
        theme(&cc.egui_ctx);
        let words = load_words();
        let mut cx = AppCtx::new(Project::new("demo"));
        let ids = build(&mut cx, &words);
        let demo = std::env::var("RAZOR_DEMO_HOOKS").map(|v| v != "0").unwrap_or(true);
        if demo {
            let s = cx.sequence();
            let (a1, a2) = (s.audio_tracks[0].id, s.audio_tracks[1].id);
            cx.panels.hooks.frames = Some(Box::new(DemoFrames::new(&cc.egui_ctx, &cx.project)));
            cx.panels.hooks.scopes = Some(Box::new(DemoScopes::new(&cc.egui_ctx)));
            cx.panels.hooks.meters = Some(Box::new(DemoMeters {
                tracks: vec![(a1, Meter { peak_db: [-11.5, -12.8], hold_db: [-7.9, -8.4], clipped: false }), (a2, Meter { peak_db: [-19.0, -20.5], hold_db: [-15.2, -16.0], clipped: false })],
            }));
            cx.panels.hooks.export = Some(Box::new(DemoExport::new()));
            cx.panels.hooks.ai = Some(Box::new(DemoAi::new()));
            cx.panels.hooks.transcripts = Some(Box::new(DemoTranscripts { media: ids.interview_media, words }));
            cx.panels.hooks.fonts = Some(Box::new(DemoFonts(["SF Pro Display", "SF Pro Text", "Segoe UI", "Arial", "Bahnschrift", "Impact"].iter().map(|s| s.to_string()).collect())));
        }
        let panels = panels::all();
        let page = Page::parse(&std::env::var("RAZOR_PAGE").unwrap_or_default());
        let dock = layout(&panels, page);
        let input = std::env::var("RAZOR_INPUT")
            .unwrap_or_default()
            .split(';')
            .filter_map(|s| {
                let (f, rest) = s.split_once(':')?;
                Some((f.trim().parse().ok()?, rest.to_string()))
            })
            .collect();
        let mut d = Demo {
            cx,
            panels,
            dock,
            page,
            ids,
            frame: 0,
            shot: std::env::var("RAZOR_SHOT").ok().map(PathBuf::from),
            shot_sent: false,
            shot_done: Arc::new(AtomicBool::new(false)),
            input,
            status: String::new(),
        };
        d.select_for_page();
        d
    }

    fn select_for_page(&mut self) {
        let sel = &mut self.cx.selection;
        *sel = ctx::Selection::default();
        self.cx.panels.param_focus = None;
        match self.page {
            Page::Edit | Page::Color | Page::Export => {
                sel.items = vec![self.ids.interview_v];
                sel.media = vec![self.ids.interview_media];
                self.cx.playhead = secs(3.0);
                self.cx.panels.param_focus = Some(panels::ParamRef { item: self.ids.interview_v, effect: self.ids.scale_fx, param: "scale".into() });
            }
            Page::Title => {
                sel.items = vec![self.ids.title];
                self.cx.playhead = secs(4.0);
                let it = self.cx.sequence().item(self.ids.interview_v).unwrap();
                self.cx.panels.param_focus = Some(panels::ParamRef { item: it.id, effect: self.ids.scale_fx, param: "scale".into() });
            }
            Page::Audio => {
                self.cx.playhead = secs(26.5);
                self.cx.playing = false;
            }
            Page::Ai => {
                self.cx.playhead = secs(6.25);
            }
        }
    }

    fn inject(&mut self, raw: &mut egui::RawInput) {
        let now = self.frame;
        for (f, cmd) in &self.input {
            let parts: Vec<&str> = cmd.splitn(2, ':').collect();
            let nums: Vec<f32> = parts.get(1).map(|s| s.split(',').filter_map(|n| n.trim().parse().ok()).collect()).unwrap_or_default();
            let pos = |i: usize| egui::pos2(nums.get(i).copied().unwrap_or(0.0), nums.get(i + 1).copied().unwrap_or(0.0));
            let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            match parts[0] {
                "click" if *f == now => {
                    raw.events.push(egui::Event::PointerMoved(pos(0)));
                    raw.events.push(btn(pos(0), true));
                    raw.events.push(btn(pos(0), false));
                }
                "rclick" if *f == now => {
                    raw.events.push(egui::Event::PointerMoved(pos(0)));
                    raw.events.push(egui::Event::PointerButton { pos: pos(0), button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
                    raw.events.push(egui::Event::PointerButton { pos: pos(0), button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
                }
                "dclick" if *f == now || *f + 1 == now => {
                    raw.events.push(egui::Event::PointerMoved(pos(0)));
                    raw.events.push(btn(pos(0), true));
                    raw.events.push(btn(pos(0), false));
                }
                "move" if *f == now => raw.events.push(egui::Event::PointerMoved(pos(0))),
                "drag" => {
                    // Press at f, move over 6 frames, release at f + 7.
                    let (a, b) = (pos(0), pos(2));
                    if now == *f {
                        raw.events.push(egui::Event::PointerMoved(a));
                        raw.events.push(btn(a, true));
                    } else if now > *f && now <= *f + 6 {
                        let k = (now - f) as f32 / 6.0;
                        raw.events.push(egui::Event::PointerMoved(a + (b - a) * k));
                    } else if now == *f + 7 {
                        raw.events.push(btn(b, false));
                    }
                }
                "key" if *f == now => {
                    let key = match parts.get(1).copied().unwrap_or("") {
                        "Delete" => Some(egui::Key::Delete),
                        "Enter" => Some(egui::Key::Enter),
                        "Escape" => Some(egui::Key::Escape),
                        "1" => Some(egui::Key::Num1),
                        "2" => Some(egui::Key::Num2),
                        "3" => Some(egui::Key::Num3),
                        _ => None,
                    };
                    if let Some(key) = key {
                        for pressed in [true, false] {
                            raw.events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() });
                        }
                    }
                }
                "text" if *f == now => raw.events.push(egui::Event::Text(parts.get(1).copied().unwrap_or("").to_string())),
                _ => {}
            }
        }
    }
}

impl eframe::App for Demo {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.inject(raw);
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame += 1;
        let ctx = ui.ctx().clone();
        // Commands the shell would carry out.
        for c in std::mem::take(&mut self.cx.commands) {
            match c {
                ctx::Command::Seek(t) => self.cx.playhead = t,
                ctx::Command::Status(s) => self.status = s,
                ctx::Command::OpenSource(m) => {
                    self.cx.source = Some((m, None, None));
                    self.status = format!("Open {m} in the source monitor");
                }
                other => self.status = format!("{other:?}"),
            }
        }
        egui::Panel::top("demo_top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Razor panels").strong());
                ui.separator();
                for p in Page::ALL {
                    if ui.selectable_label(self.page == p, format!("{p:?}")).clicked() && self.page != p {
                        self.page = p;
                        self.dock = layout(&self.panels, p);
                        self.select_for_page();
                    }
                }
                ui.separator();
                let rate = self.cx.sequence().settings.rate;
                ui.label(egui::RichText::new(format!("Playhead {}", self.cx.playhead.timecode(rate))).monospace());
                if ui.button("Undo").clicked() {
                    self.cx.history.undo(&mut self.cx.project);
                }
                if ui.button("Redo").clicked() {
                    self.cx.history.redo(&mut self.cx.project);
                }
                ui.label(egui::RichText::new(&self.status).weak());
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::from_rgb(20, 21, 23))).show(ui, |ui| {
            let mut style = egui_dock::Style::from_egui(ui.style().as_ref());
            style.tab_bar.bg_fill = Color32::from_rgb(22, 23, 26);
            let mut viewer = Viewer { panels: &mut self.panels, cx: &mut self.cx };
            egui_dock::DockArea::new(&mut self.dock).style(style).show_inside(ui, &mut viewer);
        });

        if let Some(path) = self.shot.clone() {
            let last_input = self.input.iter().map(|(f, c)| if c.starts_with("drag") { f + 8 } else { f + 2 }).max().unwrap_or(0);
            if !self.shot_sent && self.frame >= 10.max(last_input + 4) {
                self.shot_sent = true;
                let done = self.shot_done.clone();
                ctx.request_screenshot(move |img| {
                    let raw: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    match write_png(&path, img.resolution()[0] as u32, img.resolution()[1] as u32, &raw) {
                        Ok(()) => println!("saved {}", path.display()),
                        Err(e) => eprintln!("screenshot failed: {e}"),
                    }
                    done.store(true, Ordering::SeqCst);
                    // Leave straight away: tearing down wgpu on this driver can crash after
                    // the picture is safely on disk.
                    std::process::exit(0);
                });
            }
            if self.shot_done.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
        }
    }
}

// ------------------------------------------------------------------------------------------
// PNG writer (stored deflate blocks; screenshots only)

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, t) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c = table[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let mut raw = Vec::with_capacity((w as usize * 4 + 1) * h as usize);
    for y in 0..h as usize {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * w as usize * 4..(y + 1) * w as usize * 4]);
    }
    let mut z = vec![0x78, 0x01];
    let (mut a, mut b) = (1u32, 0u32);
    for x in &raw {
        a = (a + *x as u32) % 65521;
        b = (b + a) % 65521;
    }
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        let len = c.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    std::fs::write(path, out)
}

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1600.0, 940.0]).with_title("Razor panels (demo hooks)"),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native("Razor panels demo", opts, Box::new(|cc| Ok(Box::new(Demo::new(cc)))))
}
