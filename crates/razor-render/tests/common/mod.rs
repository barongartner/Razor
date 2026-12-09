//! Where the GPU tests write their PNGs and find their raw frames.
//!
//! On Baron's PC that's `F:\Space\Razor\TestMedia\render\...` (look at the PNGs there).
//! `RAZOR_TEST_OUT` overrides the root anywhere; otherwise machines without the F: drive (Linux
//! CI with lavapipe) use cargo's per-crate test scratch folder under `target/`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const BARON: &str = r"F:\Space\Razor\TestMedia\render";

/// The render test root (created).
pub fn root() -> PathBuf {
    let dir = if let Some(d) = std::env::var_os("RAZOR_TEST_OUT").filter(|d| !d.is_empty()) {
        PathBuf::from(d)
    } else if cfg!(windows) && Path::new(BARON).parent().is_some_and(Path::is_dir) {
        PathBuf::from(BARON)
    } else {
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("render")
    };
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    dir
}

/// A folder under the root (created).
pub fn dir(sub: &str) -> PathBuf {
    let d = root().join(sub);
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("{}: {e}", d.display()));
    d
}

/// A file in the root.
pub fn out(name: &str) -> PathBuf {
    root().join(name)
}

/// Is the ffmpeg command line tool on PATH?
pub fn have_ffmpeg() -> bool {
    static HAVE: OnceLock<bool> = OnceLock::new();
    *HAVE.get_or_init(|| Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success()))
}

/// Run ffmpeg with `args` (after `-hide_banner -loglevel error -y`), panicking with its
/// stderr when it fails.
pub fn ffmpeg(args: &[&str]) {
    let o = Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).output().expect("run ffmpeg");
    assert!(o.status.success(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

/// The raw frames `tests/render.rs` checks the uploader against: one 640x360 testsrc2 frame in
/// every upload format, each with ffmpeg's own conversion back to RGBA next to it. Made with
/// ffmpeg the first time they're missing (they're small: about 30 MB in all).
pub fn raw_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = dir("raw");
        // `done` is written last, so a run that stopped halfway makes them again.
        if !d.join("done").is_file() {
            make_raw_frames(&d);
            std::fs::write(d.join("done"), b"").unwrap();
        }
        d
    })
    .clone()
}

fn make_raw_frames(d: &Path) {
    if cfg!(windows) && d.join("hlg_yuv420p10le.raw").is_file() {
        // Baron's set, made on the helper before this generator existed.
        return;
    }
    assert!(have_ffmpeg(), "{} has no raw frames and ffmpeg isn't on PATH to make them", d.display());
    let p = |n: &str| d.join(n).to_string_lossy().into_owned();
    let raw = ["-f", "rawvideo", "-s", "640x360"];
    let src = p("src.rgba");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=640x360:r=30", "-frames:v", "1", "-pix_fmt", "rgba", "-f", "rawvideo", &src]);
    ffmpeg(&[&raw[..], &["-pix_fmt", "rgba", "-i", &src, "-pix_fmt", "bgra", "-f", "rawvideo", &p("src.bgra")]].concat());
    // Each format from the RGBA source (BT.709 limited unless named), then ffmpeg's decode of
    // exactly those samples back to RGBA as the reference.
    let cases: [(&str, &str, &str, &str); 9] = [
        ("nv12", "nv12", "bt709", "tv"),
        ("yuv420p", "yuv420p", "bt709", "tv"),
        ("yuv420p10le", "yuv420p10le", "bt709", "tv"),
        ("p010le", "p010le", "bt709", "tv"),
        ("yuv422p", "yuv422p", "bt709", "tv"),
        ("yuv422p10le", "yuv422p10le", "bt709", "tv"),
        ("yuv444p", "yuv444p", "bt709", "tv"),
        ("yuv444p10le", "yuv444p10le", "bt709", "tv"),
        ("nv12_601_full", "nv12", "bt601", "pc"),
    ];
    for (name, pix, matrix, range) in cases {
        let to = format!("scale=out_color_matrix={matrix}:out_range={range}:flags=bilinear+accurate_rnd+full_chroma_int");
        ffmpeg(&[&raw[..], &["-pix_fmt", "rgba", "-i", &src, "-vf", &to, "-pix_fmt", pix, "-f", "rawvideo", &p(&format!("{name}.raw"))]].concat());
        let back = format!("scale=in_color_matrix={matrix}:in_range={range}:flags=bilinear+accurate_rnd+full_chroma_int");
        ffmpeg(&[&raw[..], &["-pix_fmt", pix, "-i", &p(&format!("{name}.raw")), "-vf", &back, "-pix_fmt", "rgba", "-f", "rawvideo", &p(&format!("{name}.rgba"))]].concat());
    }
    // A quarter turn clockwise of the NV12 decode.
    ffmpeg(&[&raw[..], &["-pix_fmt", "rgba", "-i", &p("nv12.rgba"), "-vf", "transpose=clock", "-pix_fmt", "rgba", "-f", "rawvideo", &p("nv12_rot90.rgba")]].concat());
    // HLG BT.2020 10-bit with zscale (SDR white lands near 100 nits, as on the helper).
    ffmpeg(
        &[
            &raw[..],
            &[
                "-pix_fmt",
                "rgba",
                "-i",
                &src,
                "-vf",
                "format=gbrpf32le,zscale=tin=bt709:pin=bt709:min=gbr:rin=full:t=arib-std-b67:p=bt2020:m=bt2020nc:r=limited:npl=100,format=yuv420p10le",
                "-pix_fmt",
                "yuv420p10le",
                "-f",
                "rawvideo",
                &p("hlg_yuv420p10le.raw"),
            ],
        ]
        .concat(),
    );
}

/// The GPU for a test: the normal choice (the R7 on Baron's PC, `RAZOR_GPU` to pick another),
/// else Mesa's lavapipe over Vulkan, which Razor never picks on its own but which is all a
/// Linux CI box has.
pub fn gpu() -> razor_gpu::Gpu {
    let gpu = razor_gpu::open(None).or_else(|e| {
        eprintln!("no usable GPU ({e}), trying lavapipe");
        razor_gpu::open_with(&razor_gpu::OpenOptions { backend: Some("vulkan".into()), adapter: Some("llvmpipe".into()) })
    });
    let gpu = gpu.expect("gpu");
    eprintln!("GPU: {}", gpu.describe());
    gpu
}
