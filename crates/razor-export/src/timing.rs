//! Frame and sample math for an export: which sequence times the output frames show, how many
//! frames and samples the file gets, and where every audio block starts. All of it goes through
//! `Time` (flicks), so video and audio line up exactly and never drift.

use crate::preset::{Fit, OutputSize, Preset};
use razor_core::{FLICKS_PER_SECOND, Rate, SequenceSettings, Time, TimeRange};

/// What the sequence looks and sounds like (what the renderers produce).
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourceFormat {
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    pub sample_rate: u32,
    pub channels: u16,
}

impl From<&SequenceSettings> for SourceFormat {
    fn from(s: &SequenceSettings) -> SourceFormat {
        SourceFormat { width: s.width, height: s.height, rate: s.rate, sample_rate: s.sample_rate, channels: s.channels }
    }
}

/// Output frame k shows sequence time `start + k / rate`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Timing {
    pub range: TimeRange,
    pub rate: Rate,
    pub frames: u64,
    /// Output audio sample rate and the number of samples the file gets.
    pub sample_rate: u32,
    pub samples: u64,
}

impl Timing {
    /// `video`: whether the output has a picture. With a picture, the audio covers exactly the
    /// frames (frames x frame duration); without, the audio covers the range.
    pub fn new(range: TimeRange, rate: Rate, sample_rate: u32, video: bool) -> Timing {
        let dur = range.duration().max(Time::ZERO);
        let frames = ceil_frames(dur, rate);
        let audio_dur = if video { Time::from_frames(frames as i64, rate) } else { dur };
        Timing { range, rate, frames, sample_rate, samples: audio_dur.samples(sample_rate).max(0) as u64 }
    }
    /// Sequence time shown by output frame `k`.
    pub fn frame_time(&self, k: u64) -> Time {
        self.range.start + Time::from_frames(k as i64, self.rate)
    }
    /// Output samples from the start of the file to the start of frame `k`.
    pub fn samples_before_frame(&self, k: u64) -> u64 {
        Time::from_frames(k as i64, self.rate).samples(self.sample_rate).max(0) as u64
    }
    pub fn duration(&self) -> Time {
        Time::from_frames(self.frames as i64, self.rate)
    }
}

/// Number of frames whose start lies in `[0, dur)`.
pub fn ceil_frames(dur: Time, rate: Rate) -> u64 {
    if dur.0 <= 0 {
        return 0;
    }
    let n = dur.0 as i128 * rate.num as i128;
    let d = FLICKS_PER_SECOND as i128 * rate.den as i128;
    ((n + d - 1) / d) as u64
}

/// Where the renderer draws inside the output frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Encoded frame size.
    pub out_w: u32,
    pub out_h: u32,
    /// Size the renderer draws at.
    pub render_w: u32,
    pub render_h: u32,
    /// Letterbox: where the render goes inside the output. Fill: where the output is cut from
    /// inside the render. (0, 0) when the sizes match.
    pub offset_x: u32,
    pub offset_y: u32,
    /// True when the render is bigger than the output and gets cropped (Fill).
    pub crop: bool,
}

fn align_down(v: u32, a: u32) -> u32 {
    (v / a * a).max(a)
}

fn round_to(v: f64, a: u32) -> u32 {
    let a = a as f64;
    (((v / a).round() * a) as u32).max(a as u32)
}

/// Work out the output size and how the sequence picture fits in it.
pub fn layout(src_w: u32, src_h: u32, size: OutputSize, fit: Fit, align: (u32, u32)) -> Layout {
    let (sw, sh) = (src_w.max(1) as f64, src_h.max(1) as f64);
    let (ax, ay) = align;
    let scaled = |k: f64| (round_to(sw * k, ax), round_to(sh * k, ay));
    let (out_w, out_h) = match size {
        OutputSize::Sequence => (align_down(src_w, ax), align_down(src_h, ay)),
        OutputSize::Exact { width, height } => (align_down(width, ax), align_down(height, ay)),
        OutputSize::ShortEdge { pixels } => scaled(pixels as f64 / sw.min(sh)),
        OutputSize::LongEdge { pixels } => scaled(pixels as f64 / sw.max(sh)),
    };
    let same = Layout { out_w, out_h, render_w: out_w, render_h: out_h, offset_x: 0, offset_y: 0, crop: false };
    if !matches!(size, OutputSize::Exact { .. }) || fit == Fit::Stretch {
        return same;
    }
    let src_aspect = sw / sh;
    let out_aspect = out_w as f64 / out_h as f64;
    if (src_aspect - out_aspect).abs() < 1e-3 {
        return same;
    }
    match fit {
        Fit::Letterbox => {
            let k = (out_w as f64 / sw).min(out_h as f64 / sh);
            let rw = round_to(sw * k, ax).min(out_w);
            let rh = round_to(sh * k, ay).min(out_h);
            Layout {
                out_w,
                out_h,
                render_w: rw,
                render_h: rh,
                offset_x: ((out_w - rw) / 2) / ax * ax,
                offset_y: ((out_h - rh) / 2) / ay * ay,
                crop: false,
            }
        }
        Fit::Fill => {
            let k = (out_w as f64 / sw).max(out_h as f64 / sh);
            let rw = ((sw * k).round() as u32).max(out_w);
            let rh = ((sh * k).round() as u32).max(out_h);
            Layout { out_w, out_h, render_w: rw, render_h: rh, offset_x: (rw - out_w) / 2, offset_y: (rh - out_h) / 2, crop: true }
        }
        Fit::Stretch => same,
    }
}

/// Output rate and size for `preset` on a sequence.
pub fn output_layout(preset: &Preset, src: &SourceFormat) -> Option<(Layout, Rate)> {
    let v = preset.video.as_ref()?;
    let l = layout(src.width, src.height, v.size, v.fit, v.pix_fmt.alignment());
    Some((l, v.rate.unwrap_or(src.rate)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_count_is_exact() {
        let r = Rate::FPS_30;
        let t = Timing::new(TimeRange::new(Time::ZERO, Time::from_secs(2.0)), r, 48000, true);
        assert_eq!(t.frames, 60);
        assert_eq!(t.samples, 96000);
        // A range ending mid-frame still includes that frame.
        let t = Timing::new(TimeRange::new(Time::ZERO, Time::from_frames(10, r) + Time(1)), r, 48000, true);
        assert_eq!(t.frames, 11);
        // NTSC: 1001 frames of 29.97 last 33.4000333 s, so 1,603,201.6 samples, floored.
        let t = Timing::new(TimeRange::new(Time::ZERO, Time::from_frames(1001, Rate::FPS_29_97)), Rate::FPS_29_97, 48000, true);
        assert_eq!(t.frames, 1001);
        assert_eq!(t.samples, 1_603_201);
        assert_eq!(t.samples_before_frame(1), 1601);
        assert_eq!(t.samples_before_frame(2), 3203);
    }

    #[test]
    fn range_start_offsets_frames() {
        let r = Rate::FPS_25;
        let t = Timing::new(TimeRange::new(Time::from_secs(10.0), Time::from_secs(11.0)), r, 48000, true);
        assert_eq!(t.frames, 25);
        assert_eq!(t.frame_time(0), Time::from_secs(10.0));
        assert_eq!(t.frame_time(5), Time::from_secs(10.2));
    }

    #[test]
    fn audio_only_covers_range() {
        let t = Timing::new(TimeRange::new(Time::ZERO, Time::from_millis(1500)), Rate::FPS_30, 44100, false);
        assert_eq!(t.samples, 66150);
    }

    #[test]
    fn short_edge_keeps_orientation() {
        let l = layout(1080, 1920, OutputSize::ShortEdge { pixels: 1080 }, Fit::Letterbox, (2, 2));
        assert_eq!((l.out_w, l.out_h), (1080, 1920));
        let l = layout(3840, 2160, OutputSize::ShortEdge { pixels: 1080 }, Fit::Letterbox, (2, 2));
        assert_eq!((l.out_w, l.out_h), (1920, 1080));
        let l = layout(1920, 1080, OutputSize::LongEdge { pixels: 480 }, Fit::Letterbox, (1, 1));
        assert_eq!((l.out_w, l.out_h), (480, 270));
    }

    #[test]
    fn letterbox_and_fill() {
        let l = layout(1920, 1080, OutputSize::Exact { width: 1080, height: 1920 }, Fit::Letterbox, (2, 2));
        assert_eq!((l.out_w, l.out_h), (1080, 1920));
        assert_eq!((l.render_w, l.render_h), (1080, 608));
        assert_eq!((l.offset_x, l.offset_y), (0, 656));
        assert!(!l.crop);
        let l = layout(1920, 1080, OutputSize::Exact { width: 1080, height: 1080 }, Fit::Fill, (2, 2));
        assert_eq!((l.render_w, l.render_h), (1920, 1080));
        assert_eq!((l.offset_x, l.offset_y), (420, 0));
        assert!(l.crop);
        let l = layout(1080, 1920, OutputSize::Exact { width: 1080, height: 1920 }, Fit::Letterbox, (2, 2));
        assert_eq!(l.render_w, 1080);
        assert_eq!(l.offset_y, 0);
    }

    #[test]
    fn odd_sizes_round_to_chroma_alignment() {
        let l = layout(1081, 1921, OutputSize::Sequence, Fit::Letterbox, (2, 2));
        assert_eq!((l.out_w, l.out_h), (1080, 1920));
    }
}
