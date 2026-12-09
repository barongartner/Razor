//! Decode benchmark: `cargo run -p razor-media --example bench -- [--frames N] [--threads N]
//! [--adapter N] [--runs N] <files...>`. Hardware is `HwDecode::Auto` (QuickSync first) unless
//! `--adapter` picks a D3D11 adapter. Kept short on purpose (a few hundred frames per test)
//! so it doesn't hog the PC.
//!
//! Prints wall-clock fps (best of `--runs`) and process CPU time per frame. On a shared,
//! busy machine the CPU time is the trustworthy number: it doesn't change with load.

use razor_core::Time;
use razor_media::*;
use std::path::PathBuf;
use std::time::Instant;

#[cfg(windows)]
mod cpu {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(h: isize, create: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    /// User plus kernel CPU seconds used by this process so far.
    pub fn seconds() -> f64 {
        let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        (k + u) as f64 / 1e7
    }
}
#[cfg(not(windows))]
mod cpu {
    pub fn seconds() -> f64 {
        // utime + stime from /proc/self/stat, in clock ticks (100 per second on Linux).
        let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let f: Vec<&str> = s.rsplit(')').next().unwrap_or("").split_whitespace().collect();
        let t = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        (t(11) + t(12)) / 100.0
    }
}

fn main() -> anyhow::Result<()> {
    let mut frames = 300usize;
    let mut threads = 0usize;
    let mut hw = HwDecode::Auto;
    let mut runs = 3usize;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--frames" => frames = args.next().unwrap().parse()?,
            "--threads" => threads = args.next().unwrap().parse()?,
            "--adapter" => hw = HwDecode::D3d11va { adapter: args.next().unwrap().parse()? },
            "--runs" => runs = args.next().unwrap().parse()?,
            _ => files.push(PathBuf::from(a)),
        }
    }
    for f in &files {
        let info = probe(f)?;
        let v = info.video.as_ref().unwrap();
        println!(
            "\n{}: {} {}x{} {:.3} fps {} {}-bit, {:.1} s, {:.1} Mbps",
            f.file_name().unwrap().to_string_lossy(),
            v.codec,
            v.width,
            v.height,
            v.rate.fps(),
            v.pix_fmt,
            v.bit_depth,
            info.duration.secs(),
            proxy::bitrate(&info) as f64 / 1e6
        );
        let configs = [
            ("software", DecoderOptions { hw: HwDecode::Off, threads, ..Default::default() }),
            ("hardware", DecoderOptions { hw, threads, ..Default::default() }),
        ];
        for (name, opts) in configs {
            let mut best_fps = 0f64;
            let mut best_cpu = f64::MAX;
            let mut n = 0;
            let mut layout = None;
            let mut on_gpu = false;
            for _ in 0..runs.max(1) {
                let mut d = VideoDecoder::open(f, &opts)?;
                let first = d.seek_to(Time::ZERO)?;
                layout = Some(first.layout);
                on_gpu = d.hw_active();
                if name == "hardware" && !on_gpu {
                    break;
                }
                let (t1, c1) = (Instant::now(), cpu::seconds());
                n = 0;
                while n < frames {
                    match d.next_frame()? {
                        Some(_) => n += 1,
                        None => break,
                    }
                }
                let (secs, cpu_s) = (t1.elapsed().as_secs_f64(), cpu::seconds() - c1);
                best_fps = best_fps.max(n as f64 / secs);
                best_cpu = best_cpu.min(cpu_s * 1000.0 / n.max(1) as f64);
            }
            if name == "hardware" && !on_gpu {
                println!("  {name:9}: not available for this file (fell back to software)");
                continue;
            }
            // Seeks: spread over the file, deterministic order, fresh decoder.
            let mut d = VideoDecoder::open(f, &opts)?;
            d.seek_to(Time::ZERO)?;
            let dur = info.duration.secs().max(0.5);
            let pts: Vec<Time> = (0..8).map(|i| Time::from_secs(dur * ((i * 5 % 8) as f64 + 0.5) / 8.0)).collect();
            let t2 = Instant::now();
            let f0 = d.stats().frames_decoded;
            for t in &pts {
                d.seek_to(*t)?;
            }
            let exact_ms = t2.elapsed().as_secs_f64() * 1000.0 / pts.len() as f64;
            let exact_frames = (d.stats().frames_decoded - f0) as f64 / pts.len() as f64;
            let t3 = Instant::now();
            for t in &pts {
                d.seek_fast(*t + Time::from_millis(7))?;
            }
            let fast_ms = t3.elapsed().as_secs_f64() * 1000.0 / pts.len() as f64;
            println!(
                "  {name:9}: {best_fps:6.0} fps wall (best of {runs}), {best_cpu:5.2} ms CPU/frame, {n} frames {:?}, threads {} | exact seek {exact_ms:5.0} ms ({exact_frames:.0} frames), fast seek {fast_ms:4.1} ms",
                layout.unwrap(),
                if on_gpu { 1 } else if threads == 0 { default_threads() } else { threads },
            );
        }
    }
    Ok(())
}
