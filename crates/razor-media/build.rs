//! Sets `razor_ff7` when the FFmpeg being linked is 7.0 or newer (stream groups, the HEIF tile
//! grid). ffmpeg-sys-next publishes the detected version through its `links = "ffmpeg"`
//! metadata. Windows builds use FFmpeg 8.1 and always get it; Linux distros with FFmpeg 6.1
//! still build.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(razor_ff7)");
    println!("cargo:rerun-if-env-changed=DEP_FFMPEG_FFMPEG_7_0");
    if std::env::var("DEP_FFMPEG_FFMPEG_7_0").as_deref() == Ok("true") {
        println!("cargo:rustc-cfg=razor_ff7");
    }
}
