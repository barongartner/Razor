//! Print what razor-media sees in a file:
//! `cargo run -p razor-media --example inspect -- <file> [step seconds] [--hw] [--noskip]
//! [--verify] [--shuffle]`
//!
//! Shows the probe result, then for each step the keyframe the index points at, what a fast
//! seek returns and what an exact seek returns. `--verify` decodes the whole file in order
//! first and flags every exact seek whose pixels differ from the sequential frame.

use razor_core::Time;
use razor_media::*;
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut path = None;
    let mut step = 0.5f64;
    let mut opts = DecoderOptions { hw: HwDecode::Off, threads: 2, ..Default::default() };
    let mut verify = false;
    let mut shuffle = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--hw" => opts.hw = HwDecode::D3d11va { adapter: 0 },
            "--shuffle" => shuffle = true,
            "--noskip" => opts.skip_nonref = false,
            "--verify" => verify = true,
            _ if path.is_none() => path = Some(PathBuf::from(a)),
            _ => step = a.parse()?,
        }
    }
    let path = path.expect("file");
    let info = probe(&path)?;
    println!("{}", serde_json::to_string_pretty(&info)?);
    println!("needs proxy: {:?}", proxy_reasons(&info));
    if info.video.is_none() {
        return Ok(());
    }
    let seq: Vec<(Time, u64)> = if verify {
        let mut d = VideoDecoder::open(&path, &opts)?;
        let mut v = vec![d.seek_to(Time::ZERO).map(|f| (f.pts, f.pixel_hash()))?];
        while let Some(f) = d.next_frame()? {
            v.push((f.pts, f.pixel_hash()));
        }
        println!("sequential: {} frames, hw {}", v.len(), d.hw_active());
        v
    } else {
        Vec::new()
    };
    let mut fast = VideoDecoder::open(&path, &opts)?;
    let mut exact = VideoDecoder::open(&path, &opts)?;
    let end = if info.duration == Time::MAX { 0.0 } else { info.duration.secs() };
    let mut times = Vec::new();
    let mut t = 0.0;
    while t <= end {
        times.push(t);
        t += step;
    }
    if shuffle {
        // Deterministic shuffle so runs compare.
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for i in (1..times.len()).rev() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            times.swap(i, (s % (i as u64 + 1)) as usize);
        }
    }
    let mut bad = 0;
    println!("{:>8} {:>10} {:>10} {:>10} {:>10}", "time", "index kf", "fast", "exact", "exact dur");
    for t in times {
        let tt = Time::from_secs(t);
        let kf = fast.keyframe_before(tt);
        let f = fast.seek_fast(tt)?;
        let e = exact.seek_to(tt)?;
        let check = if verify {
            let i = seq.iter().rposition(|s| s.0 <= tt).unwrap_or(0);
            if seq[i].0 == e.pts && seq[i].1 == e.pixel_hash() {
                ""
            } else {
                bad += 1;
                if seq[i].0 == e.pts { "  PIXELS DIFFER" } else { "  WRONG FRAME" }
            }
        } else {
            ""
        };
        println!(
            "{:8.3} {:>10} {:>10} {:>10} {:>10}{check}",
            t,
            kf.map(|k| format!("{:.4}", k.secs())).unwrap_or("-".into()),
            format!("{:.4}{}", f.pts.secs(), if f.keyframe { "k" } else { "" }),
            format!("{:.4}", e.pts.secs()),
            format!("{:.4}", e.duration.secs()),
        );
    }
    let s = fast.stats();
    println!("fast decoder: {} frames, {} seeks; exact decoder: {} frames, {} seeks", s.frames_decoded, s.seeks, exact.stats().frames_decoded, exact.stats().seeks);
    if verify {
        println!("{bad} exact seeks differ from sequential decoding");
    }
    Ok(())
}
