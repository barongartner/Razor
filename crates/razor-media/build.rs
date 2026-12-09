// Turns ffmpeg-sys-next's version flags into cfgs for this crate: `ffmpeg_7_1` when the
// FFmpeg the bindings were generated from has stream groups (HEIF tile grids) and the const
// swr_convert signature. Baron's toolchain is FFmpeg 8.1; older system FFmpeg (Ubuntu's 6.1)
// still builds, without tile grid sizes.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(ffmpeg_7_1)");
    if std::env::var("DEP_FFMPEG_FFMPEG_7_1").as_deref() == Ok("true") {
        println!("cargo:rustc-cfg=ffmpeg_7_1");
    }
}
