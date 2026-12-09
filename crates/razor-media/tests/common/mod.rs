//! Test media: generated with the ffmpeg CLI into F:\Space\Razor\TestMedia\media the first
//! time a test needs it (override the folder with RAZOR_TEST_MEDIA).

#![allow(dead_code)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

static GEN: Mutex<()> = Mutex::new(());

pub fn dir() -> PathBuf {
    std::env::var_os("RAZOR_TEST_MEDIA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"F:\Space\Razor\TestMedia\media"))
}

pub fn out_dir() -> PathBuf {
    let d = dir().join("Test Output");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ffmpeg(args: &[&str]) {
    // -nostdin and a null stdin: in a detached job (the render helper) ffmpeg otherwise stops
    // on terminal input and the test hangs.
    let st = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .current_dir(dir())
        .stdin(std::process::Stdio::null())
        .status()
        .expect("ffmpeg on PATH");
    assert!(st.success(), "ffmpeg {args:?} failed");
}

/// Path of a test file, generating it if it's missing.
pub fn media(name: &str) -> PathBuf {
    // Sources first, before taking the lock (it isn't reentrant).
    match name {
        "Rotated 360p.mp4" => drop(media("Plain 360p.mp4")),
        "HEVC10 Vertical.mov" => drop(media("HEVC10 Landscape.mov")),
        _ => {}
    }
    let _g = GEN.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(dir()).unwrap();
    let p = dir().join(name);
    if p.exists() {
        return p;
    }
    match name {
        "H264 1080p30.mp4" => ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
            "-t", "10", "-c:v", "libx264", "-preset", "veryfast", "-g", "60", "-bf", "2", "-pix_fmt", "yuv420p", "-c:a", "aac", "-ac", "2", "-b:a", "128k", name,
        ]),
        "Plain 360p.mp4" => ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30", "-t", "3", "-c:v", "libx264", "-preset", "veryfast", "-g", "30", "-pix_fmt", "yuv420p", name]),
        "Anamorphic 360p.mp4" => ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=size=480x360:rate=30", "-t", "1", "-vf", "setsar=4/3", "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", name,
        ]),
        "Rotated 360p.mp4" => ffmpeg(&["-display_rotation", "90", "-i", "Plain 360p.mp4", "-c", "copy", name]),
        "VFR 360p.mp4" => ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30", "-frames:v", "45", "-vf", "setpts='if(lt(N,30),N/30,1+(N-30)/15)/TB'",
            "-fps_mode", "passthrough", "-video_track_timescale", "600", "-c:v", "libx264", "-preset", "veryfast", "-g", "15", "-bf", "2", "-pix_fmt", "yuv420p", name,
        ]),
        "Sine 44k Mono.wav" => ffmpeg(&["-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=44100", "-t", "3", "-ac", "1", name]),
        "Sine 48k Stereo.m4a" => ffmpeg(&["-f", "lavfi", "-i", "sine=frequency=500:sample_rate=48000", "-t", "5", "-ac", "2", "-c:a", "aac", "-b:a", "160k", name]),
        "Bars.png" => ffmpeg(&["-f", "lavfi", "-i", "smptebars=size=1280x720", "-frames:v", "1", name]),
        "Bars.jpg" => ffmpeg(&["-f", "lavfi", "-i", "smptebars=size=1280x720", "-frames:v", "1", "-q:v", "3", name]),
        "Bars.webp" => ffmpeg(&["-f", "lavfi", "-i", "smptebars=size=1280x720", "-frames:v", "1", "-c:v", "libwebp", name]),
        "Alpha.png" => ffmpeg(&["-f", "lavfi", "-i", "color=c=red@0.5:size=64x48,format=rgba", "-frames:v", "1", name]),
        "HEVC10 Landscape.mov" => ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30", "-f", "lavfi", "-i", "sine=frequency=300:sample_rate=48000", "-t", "2",
            "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", "-x265-params", "log-level=error", "-tag:v", "hvc1", "-c:a", "aac", name,
        ]),
        "HEVC10 Vertical.mov" => ffmpeg(&["-display_rotation", "-90", "-i", "HEVC10 Landscape.mov", "-c", "copy", name]),
        other => panic!("no recipe for test media {other}; put it in {}", dir().display()),
    }
    assert!(p.exists(), "ffmpeg did not make {name}");
    p
}

/// Optional media that can't be generated (real footage, helper renders). None if absent.
pub fn optional(name: &str) -> Option<PathBuf> {
    let p = dir().join(name);
    p.exists().then_some(p)
}
