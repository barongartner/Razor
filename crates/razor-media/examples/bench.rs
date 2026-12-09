//! Decode benchmark: `cargo run -p razor-media --release --example bench -- [--frames N]
//! [--threads N] [--adapter N] <files...>`. Kept short on purpose (a few hundred frames per
//! test) so it doesn't hog the PC.

use razor_core::Time;
use razor_media::*;
use std::path::PathBuf;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let mut frames = 300usize;
    let mut threads = 0usize;
    let mut adapter = 0u32;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--frames" => frames = args.next().unwrap().parse()?,
            "--threads" => threads = args.next().unwrap().parse()?,
            "--adapter" => adapter = args.next().unwrap().parse()?,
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
            ("d3d11va", DecoderOptions { hw: HwDecode::D3d11va { adapter }, threads, ..Default::default() }),
        ];
        for (name, opts) in configs {
            let t0 = Instant::now();
            let mut d = VideoDecoder::open(f, &opts)?;
            let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let first = d.seek_to(Time::ZERO)?;
            if name == "d3d11va" && !d.hw_active() {
                println!("  {name:9}: not available for this file (fell back to software)");
                continue;
            }
            let t1 = Instant::now();
            let mut n = 0;
            while n < frames {
                match d.next_frame()? {
                    Some(_) => n += 1,
                    None => break,
                }
            }
            let secs = t1.elapsed().as_secs_f64();
            let fps = n as f64 / secs;
            // Seeks: spread over the file, deterministic.
            let dur = info.duration.secs().max(0.5);
            let pts: Vec<Time> = (0..8).map(|i| Time::from_secs(dur * ((i * 37 % 8) as f64 + 0.5) / 8.0)).collect();
            let t2 = Instant::now();
            for t in &pts {
                d.seek_to(*t)?;
            }
            let exact_ms = t2.elapsed().as_secs_f64() * 1000.0 / pts.len() as f64;
            let t3 = Instant::now();
            for t in &pts {
                d.seek_fast(*t + Time::from_millis(7))?;
            }
            let fast_ms = t3.elapsed().as_secs_f64() * 1000.0 / pts.len() as f64;
            println!(
                "  {name:9}: {fps:7.1} fps sequential ({n} frames, {:?}, threads {}), exact seek {exact_ms:6.1} ms, fast seek {fast_ms:5.1} ms, open {open_ms:.0} ms",
                first.layout,
                if d.hw_active() { 1 } else if threads == 0 { default_threads() } else { threads },
            );
        }
    }
    Ok(())
}
