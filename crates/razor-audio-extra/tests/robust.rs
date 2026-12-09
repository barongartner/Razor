//! Every effect, default and demo settings, at several rates, channel counts and block sizes:
//! finite, bounded output on silence, full-scale square waves, 0 dBFS noise, DC and impulses,
//! and silence back after silence (no self-oscillation, no stuck DC).

use razor_audio::dsp::Planar;
use razor_audio_extra::{Ctx, IMPLEMENTED, demo_instance, make};
use razor_core::{EffectId, Time, registry};

#[derive(Copy, Clone, Debug)]
enum Sig {
    Silence,
    Square,
    Noise,
    Dc,
    Impulses,
}

fn sample(s: Sig, i: usize, c: usize, seed: &mut u32) -> f32 {
    match s {
        Sig::Silence => 0.0,
        // Full scale, 60 Hz-ish and 3 kHz-ish, opposite polarity per channel.
        Sig::Square => {
            let p = if c % 2 == 0 { 800 } else { 16 };
            if (i / p) % 2 == 0 { 1.0 } else { -1.0 }
        }
        Sig::Noise => {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            (*seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        }
        Sig::Dc => 1.0,
        Sig::Impulses => {
            if i % 4801 == 0 {
                1.0
            } else {
                0.0
            }
        }
    }
}

#[test]
fn no_nan_no_blowups_and_silence_returns() {
    let mut failures = Vec::new();
    for id in IMPLEMENTED {
        let insts = [
            registry::get(id).unwrap().instantiate(EffectId(1)),
            demo_instance(id).unwrap(),
        ];
        for e in &insts {
            for (rate, ch, block) in [
                (48000.0, 2usize, 1024usize),
                (44100.0, 1, 17),
                (96000.0, 6, 256),
                (48000.0, 2, 1),
            ] {
                for sig in [
                    Sig::Silence,
                    Sig::Square,
                    Sig::Noise,
                    Sig::Dc,
                    Sig::Impulses,
                ] {
                    let mut p = make(id, rate, ch, 1024).unwrap();
                    p.configure(e);
                    let mut buf = Planar::new(ch, block);
                    let mut seed = 0x1234_5678u32;
                    let total = rate as usize; // one second of signal, then one of silence
                    let mut peak = 0.0f32;
                    let mut tail = 0.0f32;
                    let mut t = 0usize;
                    while t < total * 2 {
                        let n = block.min(total * 2 - t);
                        buf.set_len(ch, n);
                        for c in 0..ch {
                            for (i, s) in buf.ch_mut(c).iter_mut().enumerate() {
                                *s = if t + i < total {
                                    sample(sig, t + i, c, &mut seed)
                                } else {
                                    0.0
                                };
                            }
                        }
                        p.process(
                            e,
                            &Ctx {
                                rate,
                                t: Time::from_samples(t as i64, rate as u32),
                            },
                            &mut buf,
                        );
                        for c in 0..ch {
                            for (i, s) in buf.ch(c).iter().enumerate() {
                                if !s.is_finite() {
                                    peak = f32::INFINITY;
                                } else {
                                    peak = peak.max(s.abs());
                                    // Last 100 ms of the silent second.
                                    if t + i > total * 2 - total / 10 {
                                        tail = tail.max(s.abs());
                                    }
                                }
                            }
                        }
                        t += n;
                    }
                    // Room tone deliberately makes sound in silence; everything else must decay.
                    let generator = *id == "razor.audio.room_tone";
                    let ok_peak = peak.is_finite() && peak < 8.0;
                    let ok_tail = generator || tail < 1e-3;
                    if !ok_peak || !ok_tail {
                        failures.push(format!(
                            "{id} {sig:?} {rate} Hz {ch} ch block {block}: peak {peak}, tail {tail}"
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn latency_matches_the_reported_value() {
    // Effects that report latency: an impulse comes out at exactly that offset (with settings
    // where they are otherwise linear and flat).
    use razor_core::Value;
    for (id, tweak) in [
        ("razor.audio.pitch_shift", None),
        ("razor.audio.saturation", Some(("drive", 0.0))),
    ] {
        let mut e = registry::get(id).unwrap().instantiate(EffectId(1));
        if let Some((k, v)) = tweak {
            e.params.get_mut(k).unwrap().value = Value::Float(v);
            e.params.get_mut("mode").unwrap().value = Value::Choice("hard".into());
        }
        let mut p = make(id, 48000.0, 1, 1024).unwrap();
        p.configure(&e);
        let lat = p.latency();
        assert!(lat > 0, "{id}");
        let mut buf = Planar::new(1, 8192);
        buf.set_len(1, 8192);
        buf.ch_mut(0).fill(0.0);
        buf.ch_mut(0)[100] = 0.1;
        p.process(
            &e,
            &Ctx {
                rate: 48000.0,
                t: Time::ZERO,
            },
            &mut buf,
        );
        let (k, _) = buf.ch(0).iter().enumerate().fold((0, 0.0f32), |a, (i, v)| {
            if v.abs() > a.1 { (i, v.abs()) } else { a }
        });
        assert_eq!(k, 100 + lat, "{id}: impulse at {k}, latency {lat}");
    }
}
