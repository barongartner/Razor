//! Shared bits for razor-runtime's tests: scratch folder, a seeded random source, and a reader
//! for the frame numbers burned into the testkit clips ("F 123  00:00:04.100" in yellow,
//! top left of the upright picture).

#![allow(dead_code)]

use image::RgbaImage;
use razor_core::Time;
use razor_engine::{DecodeMode, DecodeRequest, DecodeResult, DecodeService, DecodedFrame, Priority};
use razor_runtime::{MediaDecoder, MediaFrame};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The cargo wrapper starts tests at below-normal priority, next to every other build on the
/// PC. `RAZOR_TEST_NORMAL_PRIORITY=1` puts this test process back at normal priority, where
/// Razor.exe runs, for measurements that should match the app.
pub fn priority_like_the_app() -> bool {
    if std::env::var_os("RAZOR_TEST_NORMAL_PRIORITY").is_none() {
        return false;
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> isize;
            fn SetPriorityClass(process: isize, class: u32) -> i32;
        }
        const NORMAL_PRIORITY_CLASS: u32 = 0x20;
        unsafe { SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS) != 0 }
    }
    #[cfg(not(windows))]
    false
}

/// Scratch output (frames saved for eyeballing), on F:.
pub fn scratch() -> PathBuf {
    let d = PathBuf::from(r"F:\Space\Razor\TestMedia\runtime");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The proxy of `iPhone HEVC 4K Vertical.mov`, made on the render helper with
/// `razor_media::proxy_args` (540x960 H.264, GOP 12, timestamps passed through).
pub fn iphone_proxy() -> Option<PathBuf> {
    let p = scratch().join("iPhone HEVC 4K Vertical Proxy.mp4");
    p.is_file().then_some(p)
}

pub struct Lcg(pub u64);
impl Lcg {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next() % 1_000_000) as f64 / 1_000_000.0
    }
}

/// Submit one request and wait for its result.
pub fn decode_one(dec: &Arc<MediaDecoder>, id: u64, media: razor_core::MediaId, path: &str, t: Time, mode: DecodeMode) -> DecodedFrame<MediaFrame> {
    let (tx, rx) = crossbeam_channel::unbounded::<DecodeResult<MediaFrame>>();
    dec.submit(DecodeRequest { id, media: Some(media), path: Arc::from(path), time: t, mode, priority: Priority::Now }, &tx);
    let r = rx.recv_timeout(Duration::from_secs(60)).expect("decode result");
    assert_eq!(r.id, id);
    assert!(rx.try_recv().is_err(), "exactly one result per request");
    r.result.unwrap_or_else(|e| panic!("decode at {t} failed: {e}"))
}

// ---------------------------------------------------------------------------------------------
// Burned-in frame numbers
// ---------------------------------------------------------------------------------------------

/// Size frames are read at: half of the 2160x3840 original (the proxy is scaled up to it).
pub const OCR_W: u32 = 1080;
pub const OCR_H: u32 = 1920;
/// Inside the black box behind the number line ("F n  hh:mm:ss.mmm", 84 px text at
/// y = 40 + 84 * 1.7 on the original), at OCR size. Outside the box the moving test pattern
/// shows through unshaded (yellow bars included), so the region stays inside it.
const ROWS: (u32, u32) = (88, 128);
const COLS: (u32, u32) = (16, 520);
const GW: usize = 12;
const GH: usize = 18;

#[derive(Clone, Debug)]
pub struct Glyph {
    cells: [f32; GW * GH],
    aspect: f32,
}

/// Ink of the bright text on the 65% black box: the box lets at most 35% of the background
/// luma through, the yellow text is about 93% luma. 0..1.
fn yellow(img: &RgbaImage, x: u32, y: u32) -> f32 {
    let p = img.get_pixel(x, y).0;
    let luma = (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0;
    ((luma - 0.35) / 0.5).clamp(0.0, 1.0)
}

const INK: f32 = 0.5;

/// The glyphs of the first two words on the number line: "F" and the number's digits.
fn words(img: &RgbaImage) -> Option<(Vec<(u32, u32)>, Vec<(u32, u32)>, (u32, u32))> {
    let (r0, r1) = ROWS;
    let (c0, c1) = COLS;
    let mut cols = Vec::new();
    let (mut top, mut bottom) = (u32::MAX, 0);
    for x in c0..c1 {
        let mut any = false;
        for y in r0..r1 {
            if yellow(img, x, y) > INK {
                any = true;
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
        cols.push(any);
    }
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut start = None;
    for (i, &c) in cols.iter().enumerate() {
        match (c, start) {
            (true, None) => start = Some(i as u32 + c0),
            (false, Some(s)) => {
                runs.push((s, i as u32 + c0));
                start = None;
            }
            _ => {}
        }
    }
    // Word breaks are spaces (a whole character cell); gaps inside a word are a few pixels.
    let mut ws: Vec<Vec<(u32, u32)>> = Vec::new();
    for r in runs {
        match ws.last_mut() {
            Some(w) if r.0 - w.last().unwrap().1 < 16 => w.push(r),
            _ => ws.push(vec![r]),
        }
    }
    if ws.len() < 2 || top > bottom {
        return None;
    }
    // Digit height from the "F" (cap height == digit height in a mono font).
    let f = ws[0][0];
    let (mut ft, mut fb) = (u32::MAX, 0);
    for x in f.0..f.1 {
        for y in r0..r1 {
            if yellow(img, x, y) > INK {
                ft = ft.min(y);
                fb = fb.max(y);
            }
        }
    }
    Some((ws[0].clone(), ws[1].clone(), (ft, fb + 1)))
}

fn glyph(img: &RgbaImage, cols: (u32, u32), rows: (u32, u32)) -> Glyph {
    let (x0, x1) = cols;
    let (y0, y1) = rows;
    let (w, h) = ((x1 - x0) as f32, (y1 - y0) as f32);
    let mut cells = [0.0f32; GW * GH];
    for gy in 0..GH {
        for gx in 0..GW {
            // Area average over the cell.
            let xa = x0 as f32 + w * gx as f32 / GW as f32;
            let xb = x0 as f32 + w * (gx + 1) as f32 / GW as f32;
            let ya = y0 as f32 + h * gy as f32 / GH as f32;
            let yb = y0 as f32 + h * (gy + 1) as f32 / GH as f32;
            let (mut s, mut n) = (0.0, 0.0);
            let mut y = ya.floor() as u32;
            while (y as f32) < yb && y < y1 {
                let mut x = xa.floor() as u32;
                while (x as f32) < xb && x < x1 {
                    s += yellow(img, x, y);
                    n += 1.0;
                    x += 1;
                }
                y += 1;
            }
            cells[gy * GW + gx] = if n > 0.0 { s / n } else { 0.0 };
        }
    }
    Glyph { cells, aspect: w / h.max(1.0) }
}

fn dist(a: &Glyph, b: &Glyph) -> f32 {
    a.cells.iter().zip(&b.cells).map(|(x, y)| (x - y).abs()).sum::<f32>() + 40.0 * (a.aspect - b.aspect).abs()
}

/// Reads burned-in frame numbers, with digit shapes learned from frames 0 to 9 of the same
/// file (each shows one digit).
#[derive(Default)]
pub struct FrameNumbers {
    digits: Vec<Option<Glyph>>,
}

impl FrameNumbers {
    pub fn new() -> FrameNumbers {
        FrameNumbers { digits: vec![None; 10] }
    }
    /// Learn digit `d` from a frame whose number is `d`.
    pub fn learn(&mut self, img: &RgbaImage, d: usize) {
        let (_, num, rows) = words(img).expect("number line in frame");
        assert_eq!(num.len(), 1, "frame {d} should show one digit, found {} glyphs", num.len());
        self.digits[d] = Some(glyph(img, num[0], rows));
    }
    pub fn ready(&self) -> bool {
        self.digits.iter().all(|g| g.is_some())
    }
    /// The number burned into an upright `OCR_W` x `OCR_H` frame.
    pub fn read(&self, img: &RgbaImage) -> Option<i64> {
        let (f, num, rows) = words(img)?;
        if f.len() != 1 || num.is_empty() || num.len() > 4 {
            return None;
        }
        let mut v = 0i64;
        for &g in &num {
            let gl = glyph(img, g, rows);
            let best = self
                .digits
                .iter()
                .enumerate()
                .filter_map(|(d, t)| t.as_ref().map(|t| (d, dist(&gl, t))))
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            v = v * 10 + best.0 as i64;
        }
        Some(v)
    }
}
