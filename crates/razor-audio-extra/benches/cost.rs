//! CPU cost of every effect: 10 s of stereo at 48 kHz in 256-frame blocks, settings from
//! `demo_instance` (each effect doing real work). Run in release:
//!
//! `cargo bench -p razor-audio-extra`

use razor_audio::dsp::Planar;
use razor_audio_extra::{Ctx, IMPLEMENTED, demo_instance, make, sidechain};
use razor_core::Time;

fn main() {
    let rate = 48000.0;
    let block = 256;
    let blocks = (rate as usize * 10) / block;
    // The ducker's source track keeps publishing a voice-level signal.
    let bus = sidechain::global();
    println!("{:32} {:>10} {:>12}", "effect", "ms / 10 s", "% of a core");
    let mut total = 0.0;
    for id in IMPLEMENTED {
        let e = demo_instance(id).unwrap();
        let mut p = make(id, rate, 2, 1024).unwrap();
        p.configure(&e);
        let mut buf = Planar::new(2, block);
        let mut seed = 1u32;
        let mut best = f64::MAX;
        for _round in 0..3 {
            p.reset();
            let t0 = std::time::Instant::now();
            for b in 0..blocks {
                let at = (b * block) as i64;
                bus.publish(1, if (b / 100) % 2 == 0 { 0.1 } else { 0.0 }, at);
                buf.set_len(2, block);
                for c in 0..2 {
                    for (i, s) in buf.ch_mut(c).iter_mut().enumerate() {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        let n = ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.05;
                        *s = 0.3 * (((b * block + i) as f32) * 0.0288).sin() + n;
                    }
                }
                p.process(
                    &e,
                    &Ctx {
                        rate,
                        t: Time::from_samples(at, rate as u32),
                    },
                    &mut buf,
                );
                std::hint::black_box(buf.ch(0)[0]);
            }
            best = best.min(t0.elapsed().as_secs_f64());
        }
        total += best;
        println!("{id:32} {:>10.1} {:>11.2}%", best * 1000.0, best * 10.0);
    }
    println!(
        "{:32} {:>10.1} {:>11.2}%",
        "all together",
        total * 1000.0,
        total * 10.0
    );
}
