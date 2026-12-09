//! What every library file is supposed to be. `testkit-manifest` probes each file and checks it
//! against `expected` (a subset of the manifest facts: every key given must match, numbers to
//! a small tolerance). `expected.design` holds facts ffprobe can't see (tempo, cut frames) and
//! isn't checked.

use crate::id;
use serde_json::{Value, json};

pub struct Spec {
    pub id: &'static str,
    pub file: &'static str,
    pub what: &'static str,
    pub tags: &'static [&'static str],
    pub expected: Value,
    pub truth: &'static [&'static str],
}

fn v(id: &'static str, file: &'static str, what: &'static str, tags: &'static [&'static str], expected: Value, truth: &'static [&'static str]) -> Spec {
    Spec { id, file, what, tags, expected, truth }
}

fn aac(sr: u32, ch: u16) -> Value {
    json!({"codec": "aac", "sample_rate": sr, "channels": ch})
}

pub fn specs() -> Vec<Spec> {
    vec![
        // Phones and cameras.
        v(id::IPHONE_HEVC_4K_VERTICAL, "video/iPhone HEVC 4K Vertical.mov",
          "iPhone-style 4K HEVC Main 10 with HLG tags, 30 fps, shot vertical: stored 3840x2160 landscape with a -90 display matrix, so it shows 2160x3840. Apple metadata keys (make, model, location, creation date). A red TOP label marks the upright top; frame number and time are burned in.",
          &["phone", "iphone", "hevc", "10bit", "4k", "vertical", "rotation", "hlg", "proxy-needed"],
          json!({"kind": "video", "container": "mov", "duration": 10.0,
                 "video": {"codec": "hevc", "profile": "Main 10", "pix_fmt": "yuv420p10le", "bit_depth": 10, "width": 3840, "height": 2160,
                           "display_width": 2160, "display_height": 3840, "rotation": 90, "fps": "30/1", "frames": 300, "vfr": false,
                           "color_primaries": "bt2020", "color_transfer": "arib-std-b67", "color_matrix": "bt2020nc"},
                 "audio": [aac(48000, 2)]}), &[]),
        v(id::IPHONE_H264_1080P60, "video/iPhone H264 1080p60.mov",
          "iPhone-style 1080p60 H.264 High, landscape, no B-frames, Apple metadata. A/V sync check: a white SYNC box shows for the first 0.1 s of every second while a 1 kHz beep plays.",
          &["phone", "iphone", "h264", "1080p", "60fps", "landscape", "av-sync"],
          json!({"kind": "video", "container": "mov", "duration": 8.0,
                 "video": {"codec": "h264", "profile": "High", "pix_fmt": "yuv420p", "width": 1920, "height": 1080, "rotation": 0, "fps": "60/1", "frames": 480, "vfr": false},
                 "audio": [aac(48000, 2)],
                 "design": {"sync_beeps": "1 kHz for 0.1 s at every whole second, with the SYNC box on screen for the same frames (0 to 5 of each second)"}}), &[]),
        v(id::PHONE_VFR, "video/Phone VFR.mp4",
          "Variable frame rate phone clip, 1080x1920 upright: 60 fps for 0 to 3 s, 30 fps for 3 to 6 s, 20 fps for 6 to 8 s, random drops after. The burned number is the 60 fps source frame and its time; every real timestamp is in truth.",
          &["phone", "h264", "vfr", "vertical"],
          json!({"kind": "video", "container": "mp4", "video": {"codec": "h264", "width": 1080, "height": 1920, "rotation": 0, "fps": "60/1", "vfr": true},
                 "audio": [aac(48000, 2)]}), &["truth/Phone VFR.timestamps.json"]),
        v(id::FILM_23976_TC, "video/Film 23.976 TC 01h.mov",
          "23.976 fps H.264 with a QuickTime timecode track starting 01:00:00:00 (burned in big at the bottom), 16-bit PCM audio.",
          &["camera", "h264", "23.976", "timecode"],
          json!({"kind": "video", "container": "mov", "timecode": "01:00:00:00",
                 "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "24000/1001", "frames": 240},
                 "audio": [{"codec": "pcm_s16le", "sample_rate": 48000, "channels": 1}]}), &[]),
        v(id::BROADCAST_2997_DF, "video/Broadcast 29.97 DF TC.mov",
          "29.97 fps H.264 with drop-frame timecode from 00:00:58;00, so it crosses the minute where frame numbers ;00 and ;01 are skipped (00:00:59;29 is followed by 00:01:00;02). Timecode burned in.",
          &["camera", "h264", "29.97", "timecode", "drop-frame"],
          json!({"kind": "video", "container": "mov", "timecode": "00:00:58;00",
                 "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30000/1001", "frames": 180},
                 "audio": [{"codec": "pcm_s16le", "sample_rate": 48000, "channels": 1}],
                 "design": {"drop_frame": true, "minute_crossing_frame": 60}}), &[]),
        v(id::PRORES_422, "video/ProRes 422 1080p25.mov",
          "ProRes 422 (standard) 10-bit 4:2:2 at 25 fps: HD bars with a moving white box, 24-bit PCM, timecode 10:00:00:00.",
          &["intermediate", "prores", "422", "10bit", "25fps", "timecode"],
          json!({"kind": "video", "container": "mov", "timecode": "10:00:00:00", "duration": 4.0,
                 "video": {"codec": "prores", "pix_fmt": "yuv422p10le", "width": 1920, "height": 1080, "fps": "25/1", "frames": 100},
                 "audio": [{"codec": "pcm_s24le", "sample_rate": 48000, "channels": 1}]}), &[]),
        v(id::DNXHR_HQ, "video/DNxHR HQ 1080p24.mov",
          "DNxHR HQ 8-bit 4:2:2 at 24 fps in MOV with 24-bit PCM.",
          &["intermediate", "dnxhr", "422", "24fps"],
          json!({"kind": "video", "container": "mov", "duration": 4.0,
                 "video": {"codec": "dnxhd", "pix_fmt": "yuv422p", "width": 1920, "height": 1080, "fps": "24/1", "frames": 96},
                 "audio": [{"codec": "pcm_s24le", "sample_rate": 48000, "channels": 1}]}), &[]),
        v(id::DNXHR_SQ_MXF, "video/DNxHR SQ 1080p24.mxf",
          "DNxHR SQ in MXF OP1a, the way Resolve and Avid hand media around.",
          &["intermediate", "dnxhr", "mxf", "24fps"],
          json!({"kind": "video", "container": "mxf",
                 "video": {"codec": "dnxhd", "pix_fmt": "yuv422p", "width": 1920, "height": 1080, "fps": "24/1", "frames": 72},
                 "audio": [{"codec": "pcm_s24le", "sample_rate": 48000}]}), &[]),
        v(id::AV1_MKV, "video/AV1 1080p30.mkv", "AV1 (SVT-AV1) 1080p30 in Matroska with Opus audio.",
          &["av1", "mkv", "opus"],
          json!({"kind": "video", "container": "mkv", "video": {"codec": "av1", "width": 1920, "height": 1080, "fps": "30/1", "frames": 180},
                 "audio": [{"codec": "opus", "sample_rate": 48000, "channels": 2}]}), &[]),
        v(id::VP9_WEBM, "video/VP9 1080p30.webm", "VP9 1080p30 in WebM with Opus audio.",
          &["vp9", "webm", "opus"],
          json!({"kind": "video", "container": "webm", "video": {"codec": "vp9", "width": 1920, "height": 1080, "fps": "30/1", "frames": 180},
                 "audio": [{"codec": "opus", "sample_rate": 48000, "channels": 2}]}), &[]),
        // Alpha.
        v(id::ALPHA_PRORES_4444, "video/Alpha ProRes 4444.mov",
          "ProRes 4444 with 16-bit alpha: a blue lower third slides in from the left on a transparent background, a 50% white box (alpha 0.5) sits top right, an opaque label box top left. Everything else is fully transparent.",
          &["alpha", "prores", "4444", "overlay"],
          json!({"kind": "video", "container": "mov", "duration": 4.0,
                 "video": {"codec": "prores", "pix_fmt": "yuva444p12le", "has_alpha": true, "width": 1920, "height": 1080, "fps": "30/1", "frames": 120}}), &[]),
        v(id::ALPHA_PNG_MOV, "video/Alpha PNG 720p.mov", "The same alpha graphic as PNG frames in MOV (RGBA), 1280x720.",
          &["alpha", "png", "overlay"],
          json!({"kind": "video", "container": "mov", "video": {"codec": "png", "pix_fmt": "rgba", "has_alpha": true, "width": 1280, "height": 720, "frames": 120}}), &[]),
        v(id::ALPHA_VP9_WEBM, "video/Alpha VP9 720p.webm",
          "The same alpha graphic as VP9 with alpha in WebM (alpha_mode 1; ffmpeg's native VP9 decoder drops the alpha, libvpx keeps it).",
          &["alpha", "vp9", "webm", "overlay"],
          json!({"kind": "video", "container": "webm", "video": {"codec": "vp9", "has_alpha": true, "width": 1280, "height": 720}}), &[]),
        // Content with ground truth.
        v(id::TALKING_HEAD, "video/Talking Head.mp4",
          "Vertical talking-head stand-in: a moving gradient with the voice's waveform, and a SAPI voice (Microsoft David) reading a reel walkthrough with deliberate dead air (pauses up to 4 s) and filler words (um, uh). The transcript truth is in razor-analysis's transcript.json format.",
          &["speech", "captions", "silences", "fillers", "vertical", "h264"],
          json!({"kind": "video", "container": "mp4", "video": {"codec": "h264", "width": 1080, "height": 1920, "fps": "30/1", "rotation": 0},
                 "audio": [aac(48000, 2)]}),
          &["truth/Talking Head.transcript.json", "truth/Talking Head.truth.json"]),
        v(id::GREEN_SCREEN, "video/Green Screen.mp4",
          "A person-shaped subject (skin-tone head, red shirt with a 4) walks left to right across pure green (#00FF00), bobbing, with soft 1.5 px edges. 4:2:0 H.264 like a phone or camera would give you. The exact matte is green_screen_matte.",
          &["chroma-key", "green-screen", "h264"],
          json!({"kind": "video", "container": "mp4", "duration": 6.0,
                 "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30/1", "frames": 180}}), &[]),
        v(id::GREEN_SCREEN_MATTE, "video/Green Screen Matte.mkv",
          "Lossless (FFV1 gray) truth matte for green_screen: white where the subject is (and the burned label box), black where a perfect key removes everything.",
          &["chroma-key", "matte", "truth", "ffv1", "lossless"],
          json!({"kind": "video", "container": "mkv", "video": {"codec": "ffv1", "pix_fmt": "gray", "width": 1920, "height": 1080, "frames": 180}}), &[]),
        v(id::SHAKY, "video/Shaky Handheld.mp4",
          "Synthetic handheld shake on a detailed still (Mandelbrot, grid, markers): a slow 50 px/s pan right plus layered-sine jitter up to about 70 px and up to 1.2 degrees of roll. The frame number is painted into the scene so it shakes with it. Truth has the exact crop and rotation of every frame.",
          &["stabilize", "shake", "h264"],
          json!({"kind": "video", "container": "mp4", "duration": 8.0,
                 "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30/1", "frames": 240}}),
          &["truth/Shaky Handheld.truth.json"]),
        v(id::SCENE_CUTS, "video/Scene Cuts.mp4",
          "20 s of nine shots with hard cuts at frames 60, 105, 180, 195, 300, 401 and 510, a 1 s dissolve (frames 420 to 450) and a 3-frame white flash at 555 that are not cuts. No audio.",
          &["scenes", "cuts", "h264", "no-audio"],
          json!({"kind": "video", "container": "mp4", "duration": 20.0,
                 "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30/1", "frames": 600}, "audio": []}),
          &["truth/Scene Cuts.truth.json"]),
        v(id::LONG_GOP, "video/Long GOP 1080p30 60s.mp4",
          "60 s of 1080p30 H.264 with a keyframe only every 300 frames (10 s) and B-frames, the frame number huge in the middle. Worst case for frame-accurate seeking and the scrub target. Music bed underneath.",
          &["seek", "scrub", "long-gop", "h264", "bench"],
          json!({"kind": "video", "container": "mp4", "duration": 60.0,
                 "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30/1", "frames": 1800},
                 "design": {"keyframe_interval": 300, "b_frames": 3}}), &[]),
        v(id::HDV_ANAMORPHIC, "video/HDV Anamorphic 1440x1080.mp4",
          "HDV-style anamorphic: stored 1440x1080 with a 4:3 sample aspect ratio, so it displays 1920x1080. The white box is stored 300x400 and must look square.",
          &["anamorphic", "sar", "h264", "25fps"],
          json!({"kind": "video", "container": "mp4",
                 "video": {"codec": "h264", "width": 1440, "height": 1080, "sar": "4:3", "display_width": 1920, "display_height": 1080, "fps": "25/1", "frames": 100}}), &[]),
        v(id::TWO_AUDIO_STREAMS, "video/Two Audio Streams.mov",
          "720p H.264 with two audio streams: stream 1 the talking head voice (\"Lav Mic\", mono), stream 2 the 120 BPM music (\"Music\", stereo).",
          &["multi-audio", "h264"],
          json!({"kind": "video", "container": "mov", "duration": 8.0,
                 "video": {"codec": "h264", "width": 1280, "height": 720, "fps": "30/1"},
                 "audio": [{"codec": "aac", "channels": 1, "title": "Lav Mic"}, {"codec": "aac", "channels": 2, "title": "Music"}]}), &[]),
        // Multicam.
        v(id::CAM_A, "multicam/Cam A Wide.mp4",
          "Multicam angle A: the whole 2560x1440 event scaled to 1080p. Starts at event time 0. Event audio (commentary, crowd, claps at 2.0, 13.7 and 27.35 s with white flashes) plus its own noise.",
          &["multicam", "h264", "sync"],
          json!({"kind": "video", "container": "mp4", "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30/1"}, "audio": [aac(48000, 2)],
                 "design": {"event_start": 0.0}}), &["truth/Multicam Event.truth.json"]),
        v(id::CAM_B, "multicam/Cam B Left Close.mp4",
          "Multicam angle B: left close-up crop, started 1.5 s after A (event frame 45), ends 2 s early, audio -4 dB.",
          &["multicam", "h264", "sync"],
          json!({"kind": "video", "container": "mp4", "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30/1"}, "audio": [aac(48000, 2)],
                 "design": {"event_start": 1.5}}), &["truth/Multicam Event.truth.json"]),
        v(id::CAM_C, "multicam/Cam C Right Close.mp4",
          "Multicam angle C: right close-up crop, started at event frame 98 (3.2667 s), audio -8 dB through a 3 kHz lowpass (a distant mic).",
          &["multicam", "h264", "sync"],
          json!({"kind": "video", "container": "mp4", "video": {"codec": "h264", "width": 1920, "height": 1080, "fps": "30/1"}, "audio": [aac(48000, 2)],
                 "design": {"event_start": 3.266667}}), &["truth/Multicam Event.truth.json"]),
        v(id::CAM_D, "multicam/Cam D Phone Vertical.mp4",
          "Multicam angle D: a vertical phone at the side (810x1440 crop scaled to 1080x1920), started at event frame 21 (0.7 s), ends 1 s early, audio -2 dB through a 300 Hz highpass.",
          &["multicam", "h264", "sync", "vertical"],
          json!({"kind": "video", "container": "mp4", "video": {"codec": "h264", "width": 1080, "height": 1920, "fps": "30/1"}, "audio": [aac(48000, 2)],
                 "design": {"event_start": 0.7}}), &["truth/Multicam Event.truth.json"]),
        // Stills.
        v(id::STILL_4K_PNG, "stills/Still 4K.png", "3840x2160 RGB PNG test pattern.", &["still", "png", "4k"],
          json!({"kind": "image", "container": "png", "video": {"codec": "png", "width": 3840, "height": 2160, "has_alpha": false}}), &[]),
        v(id::STILL_VERTICAL_JPG, "stills/Still Vertical 1080x1920.jpg", "1080x1920 JPEG, TOP label at the top.", &["still", "jpeg", "vertical"],
          json!({"kind": "image", "container": "jpg", "video": {"codec": "mjpeg", "width": 1080, "height": 1920, "rotation": 0}}), &[]),
        v(id::STILL_ALPHA_PNG, "stills/Still Alpha.png", "Frame 60 of the alpha graphic as an RGBA PNG.", &["still", "png", "alpha", "overlay"],
          json!({"kind": "image", "container": "png", "video": {"codec": "png", "pix_fmt": "rgba", "has_alpha": true, "width": 1920, "height": 1080}}), &[]),
        v(id::STILL_WEBP, "stills/Still 1080p.webp", "1920x1080 lossy WebP.", &["still", "webp"],
          json!({"kind": "image", "container": "webp", "video": {"width": 1920, "height": 1080}}), &[]),
        v(id::STILL_AVIF, "stills/Still 1080p.avif", "1920x1080 AVIF still (AV1 intra).", &["still", "avif", "av1"],
          json!({"kind": "image", "container": "avif", "video": {"codec": "av1", "width": 1920, "height": 1080}}), &[]),
        v(id::PHOTO_HEIC, "stills/Photo 12MP.heic",
          "iPhone-size 12 MP HEIC (4032x3024, single HEVC image written with pillow-heif): a noisy gradient photo with a PHOTO 12MP label, landscape.",
          &["still", "heic", "hevc", "phone"],
          json!({"kind": "image", "container": "heic"}), &[]),
        v(id::PHOTO_EXIF_ROTATED, "stills/Photo EXIF Rotated.jpg",
          "Phone photo stored landscape 4032x3024 with EXIF orientation 6, so it shows upright as 3024x4032 portrait (TOP label at the top). Tests still rotation.",
          &["still", "jpeg", "exif", "rotation", "phone"],
          json!({"kind": "image", "container": "jpg",
                 "video": {"codec": "mjpeg", "width": 4032, "height": 3024, "rotation": 90, "display_width": 3024, "display_height": 4032},
                 "design": {"exif_orientation": 6}}), &[]),
        // Audio.
        v(id::TALKING_HEAD_VOICE, "audio/Talking Head Voice.wav",
          "The talking head's voice alone: 48 kHz 16-bit mono WAV, same timing as the video.",
          &["audio", "wav", "speech", "silences", "fillers"],
          json!({"kind": "audio", "container": "wav", "audio": [{"codec": "pcm_s16le", "sample_rate": 48000, "channels": 1}]}),
          &["truth/Talking Head.transcript.json", "truth/Talking Head.truth.json"]),
        v(id::MUSIC_120_WAV, "audio/Music 120 BPM.wav",
          "Synth track at exactly 120 BPM: kick on every beat, snare on 2 and 4, hats on eighths, bass and pad changing every bar. First beat at 0.5 s, 64 beats (16 bars). 48 kHz 24-bit stereo, peaks at -1 dBFS.",
          &["audio", "wav", "music", "beats", "24bit"],
          json!({"kind": "audio", "container": "wav", "audio": [{"codec": "pcm_s24le", "sample_rate": 48000, "channels": 2}],
                 "design": {"bpm": 120, "first_beat": 0.5, "beats": 64}}), &["truth/Music 120 BPM.beats.json"]),
        v(id::MUSIC_120_MP3, "audio/Music 120 BPM.mp3", "The 120 BPM track as 192 kbps MP3 at 44.1 kHz (resampling and encoder delay).",
          &["audio", "mp3", "music", "beats", "44.1k"],
          json!({"kind": "audio", "container": "mp3", "audio": [{"codec": "mp3", "sample_rate": 44100, "channels": 2}],
                 "design": {"bpm": 120, "first_beat": 0.5, "beats": 64}}), &["truth/Music 120 BPM.beats.json"]),
        v(id::MUSIC_120_FLAC, "audio/Music 120 BPM.flac", "The 120 BPM track as 24-bit FLAC.",
          &["audio", "flac", "music", "beats"],
          json!({"kind": "audio", "container": "flac", "audio": [{"codec": "flac", "sample_rate": 48000, "channels": 2}],
                 "design": {"bpm": 120, "first_beat": 0.5, "beats": 64}}), &["truth/Music 120 BPM.beats.json"]),
        v(id::MUSIC_128_M4A, "audio/Music 128 BPM.m4a",
          "A second track at 128 BPM (beat every 0.46875 s), first beat at 0.25 s, 64 beats, as 256 kbps AAC.",
          &["audio", "aac", "m4a", "music", "beats"],
          json!({"kind": "audio", "container": "m4a", "audio": [aac(48000, 2)],
                 "design": {"bpm": 128, "first_beat": 0.25, "beats": 64}}), &["truth/Music 128 BPM.beats.json"]),
        v(id::REFERENCE_TONES, "audio/Reference Tones 48k 24-bit.wav",
          "Meter and pan reference, 48 kHz 24-bit stereo: 0 to 2 s 1 kHz at -20 dBFS both sides, 2 to 3 s digital silence, 3 to 5 s 440 Hz left only at -12 dBFS, 5 to 7 s 880 Hz right only at -12 dBFS, 7 to 10 s white noise peaking at -20 dBFS, 10 to 12 s 1 kHz at -6 dBFS.",
          &["audio", "wav", "24bit", "meters", "pan"],
          json!({"kind": "audio", "container": "wav", "duration": 12.0,
                 "audio": [{"codec": "pcm_s24le", "sample_rate": 48000, "channels": 2}],
                 "design": {"segments": [
                     {"from": 0, "to": 2, "left": "1 kHz -20 dBFS peak", "right": "1 kHz -20 dBFS peak"},
                     {"from": 2, "to": 3, "left": "silence", "right": "silence"},
                     {"from": 3, "to": 5, "left": "440 Hz -12 dBFS peak", "right": "silence"},
                     {"from": 5, "to": 7, "left": "silence", "right": "880 Hz -12 dBFS peak"},
                     {"from": 7, "to": 10, "left": "white noise, peak -20 dBFS, RMS about -24.8 dBFS", "right": "independent white noise, same level"},
                     {"from": 10, "to": 12, "left": "1 kHz -6 dBFS peak", "right": "1 kHz -6 dBFS peak"}]}}), &[]),
        v(id::SURROUND_51, "audio/Surround 5.1.m4a",
          "5.1 (side) AAC with one tone per channel to check channel order: FL 300, FR 400, FC 500, LFE 60, SL 700, SR 800 Hz, all -20 dBFS peak.",
          &["audio", "aac", "surround", "5.1"],
          json!({"kind": "audio", "container": "m4a", "audio": [{"codec": "aac", "sample_rate": 48000, "channels": 6}],
                 "design": {"channel_hz": {"FL": 300, "FR": 400, "FC": 500, "LFE": 60, "SL": 700, "SR": 800}}}), &[]),
    ]
}

/// Every key in `expected` (except `design`) must match `actual`. Numbers match within 0.05
/// (durations) or 0.1%, arrays item by item. Returns one line per mismatch.
pub fn check(expected: &Value, actual: &Value, path: &str, out: &mut Vec<String>) {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                if k == "design" {
                    continue;
                }
                let p = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
                match a.get(k) {
                    Some(av) => check(ev, av, &p, out),
                    None => out.push(format!("{p}: expected {ev}, missing")),
                }
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                out.push(format!("{path}: expected {} entries, found {}", e.len(), a.len()));
            }
            for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                check(ev, av, &format!("{path}[{i}]"), out);
            }
        }
        (Value::Number(e), Value::Number(a)) => {
            let (e, a) = (e.as_f64().unwrap_or(0.0), a.as_f64().unwrap_or(0.0));
            let tol = if path.ends_with("duration") { 0.05 } else { (e.abs() * 0.001).max(1e-9) };
            if (e - a).abs() > tol {
                out.push(format!("{path}: expected {e}, found {a}"));
            }
        }
        (e, a) => {
            if e != a {
                out.push(format!("{path}: expected {e}, found {a}"));
            }
        }
    }
}
