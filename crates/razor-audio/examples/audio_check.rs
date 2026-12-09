//! Runs real audio through the mixer: clip effects, speed, master limiter, loudness normalize.
//! Writes WAVs next to the input for checking with ffmpeg (ebur128, spectrum pictures).
//!
//! cargo run -p razor-audio --example audio_check -- "<raw f32le 48k stereo file>" [out prefix]

use razor_audio::offline::{TARGET_SOCIAL_LUFS, loudness, normalize_gain_db, render_offline};
use razor_audio::record::WavWriter;
use razor_audio::{AudioProvider, effects};
use razor_core::registry;
use razor_core::*;
use std::io::BufWriter;
use std::time::Instant;

struct RawProvider {
    data: Vec<f32>,
}

impl AudioProvider for RawProvider {
    fn read(&self, _: &AudioSource, t: Time, frames: usize, rate: u32, ch: u16, out: &mut [f32]) -> usize {
        assert_eq!(rate, 48000);
        let ch = ch as usize;
        let start = t.samples(rate);
        let total = (self.data.len() / 2) as i64;
        let mut n = 0;
        for i in 0..frames {
            let p = start + i as i64;
            if p < 0 || p >= total {
                break;
            }
            for c in 0..ch {
                out[i * ch + c] = self.data[p as usize * 2 + (c % 2)];
            }
            n += 1;
        }
        n
    }
}

fn effect(kind: &str, id: u64, set: &[(&str, Value)]) -> EffectInstance {
    let mut e = registry::get(kind).unwrap().instantiate(EffectId(id));
    for (k, v) in set {
        e.params.get_mut(*k).unwrap_or_else(|| panic!("{kind} has no {k}")).value = v.clone();
    }
    e
}

fn write_wav(path: &str, samples: &[f32]) {
    let f = std::fs::File::create(path).unwrap();
    let mut w = WavWriter::new(BufWriter::new(f), 48000, 2).unwrap();
    w.write(samples).unwrap();
    w.finish().unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let input = &args[1];
    let prefix = args.get(2).cloned().unwrap_or_else(|| input.trim_end_matches(".f32").to_string());
    let bytes = std::fs::read(input).unwrap();
    let data: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let secs = data.len() as f64 / 2.0 / 48000.0;
    let prov = RawProvider { data };
    let dur = Time::from_secs(secs);
    let seg = |speed: Speed, effects: Vec<EffectInstance>| AudioSegment {
        track: TrackId(1),
        item: ItemId(1),
        start: Time::ZERO,
        duration: if speed.rate == 1.0 { dur } else { dur.scale(1.0 / speed.rate) },
        source: AudioSource::Media { media: MediaId(1), stream: 0 },
        source_in: Time::ZERO,
        speed,
        effects,
    };
    let graph = |s: AudioSegment, master: Vec<EffectInstance>, master_db: f32| AudioGraph {
        sample_rate: 48000,
        channels: 2,
        tracks: vec![AudioTrackMix { track: TrackId(1), volume_db: 0.0, pan: 0.0, muted: false, solo: false, effects: vec![] }],
        segments: vec![s],
        fades: vec![],
        master_effects: master,
        master_volume_db: master_db,
    };
    let range = TimeRange::new(Time::ZERO, dur);

    // 1. Plain pass-through: loudness must match ffmpeg's ebur128 on the same file.
    let g = graph(seg(Speed::default(), vec![]), vec![], 0.0);
    let t0 = Instant::now();
    let r = loudness(&g, range, &prov);
    println!("plain: {r:?} ({:.0} ms)", t0.elapsed().as_secs_f64() * 1000.0);

    // 2. Voice chain: denoise, high-pass, presence, compressor, de-esser; master limiter;
    //    normalized to -14 LUFS.
    let fx = vec![
        effect("razor.audio.denoise", 10, &[]),
        effect("razor.audio.eq", 11, &[("hpf", Value::Bool(true)), ("hpf_freq", Value::Float(90.0)), ("band4_gain", Value::Float(3.0)), ("band4_freq", Value::Float(4000.0))]),
        effect("razor.audio.compressor", 12, &[("threshold", Value::Float(-24.0)), ("ratio", Value::Float(3.0)), ("makeup", Value::Float(4.0))]),
        effect("razor.audio.deesser", 13, &[]),
    ];
    let master = vec![effect("razor.audio.limiter", 20, &[("ceiling", Value::Float(-1.0))])];
    let g = graph(seg(Speed::default(), fx.clone()), master.clone(), 0.0);
    let t0 = Instant::now();
    let r = loudness(&g, range, &prov);
    let dt = t0.elapsed().as_secs_f64();
    println!("voice chain: {r:?} ({:.0} ms, {:.0}x real time)", dt * 1000.0, secs / dt);
    let gain = normalize_gain_db(&r, TARGET_SOCIAL_LUFS, -1.0);
    // The limiter is last, so normalize into it and let it catch the peaks.
    let gain = gain.max(TARGET_SOCIAL_LUFS - r.integrated_lufs);
    let mut g = graph(seg(Speed::default(), fx), master, 0.0);
    g.master_effects[0].params.get_mut("input").unwrap().value = Value::Float(gain.max(0.0));
    if gain < 0.0 {
        g.master_volume_db = gain as f32;
    }
    let out = render_offline(&g, range, &prov);
    let r2 = razor_audio::offline::loudness_of(&out, 48000, 2);
    println!("normalized (+{gain:.2} dB into the limiter): {r2:?}");
    write_wav(&format!("{prefix} Voice Chain.wav"), &out);

    // 3. Speed: 0.8x and 1.25x with pitch kept, 1.25x varispeed.
    for (rate, keep, name) in [(0.8, true, "Slow 0.8 Pitch Kept"), (1.25, true, "Fast 1.25 Pitch Kept"), (1.25, false, "Fast 1.25 Varispeed")] {
        let sp = Speed { rate, maintain_pitch: keep, ..Speed::default() };
        let s = seg(sp, vec![]);
        let len = s.duration;
        let g = graph(s, vec![], 0.0);
        let t0 = Instant::now();
        let out = render_offline(&g, TimeRange::new(Time::ZERO, len), &prov);
        let dt = t0.elapsed().as_secs_f64();
        println!("{name}: {:.3} s out ({:.0}x real time)", out.len() as f64 / 96000.0, len.secs() / dt);
        write_wav(&format!("{prefix} {name}.wav"), &out);
    }
    println!("effects implemented: {}", effects::IMPLEMENTED.len());
}
