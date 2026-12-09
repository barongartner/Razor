//! Test material for every Razor crate.
//!
//! - [`library`]: the synthetic media library on F: (`F:\Space\Razor\TestMedia\Library`, or
//!   `~/razor/testkit/Library` on the render helper, or `$RAZOR_TEST_LIBRARY`). Every file has a
//!   manifest entry with what ffprobe sees and what it was designed to be, and most have ground
//!   truth (word timings, silences, beats, cuts, camera shake, multicam offsets).
//! - [`require_media!`]: get a file's path in a test, or skip the test when the library isn't
//!   on this machine.
//! - [`demo`]: ready-made `razor_core::Project`s that use library media: a 3-track reel, a
//!   multicam edit, a captions project and a 1-hour timeline with 3000 items.
//! - [`bench`]: timing with warm-up and percentiles, frame-time and CPU/RAM sampling, and a JSON
//!   report. Targets and how each is measured: `BENCH.md`.
//!
//! The manifest and the truth files are compiled in, so demo projects and truth lookups work on
//! any machine; only tests that decode real pixels or samples need the library itself.

pub mod bench;
pub mod demo;
pub mod library;
pub mod probe;
pub mod spec;
pub mod truth;

pub use demo::{DemoKind, add_media, demo, demo_project};
pub use library::{Asset, Library, Manifest, asset, library, manifest, media_path};

/// Asset ids, so tests don't spell them by hand.
pub mod id {
    pub const IPHONE_HEVC_4K_VERTICAL: &str = "iphone_hevc_4k_vertical";
    pub const IPHONE_H264_1080P60: &str = "iphone_h264_1080p60";
    pub const PHONE_VFR: &str = "phone_vfr";
    pub const FILM_23976_TC: &str = "film_23976_tc";
    pub const BROADCAST_2997_DF: &str = "broadcast_2997_df";
    pub const PRORES_422: &str = "prores_422";
    pub const DNXHR_HQ: &str = "dnxhr_hq";
    pub const DNXHR_SQ_MXF: &str = "dnxhr_sq_mxf";
    pub const AV1_MKV: &str = "av1_mkv";
    pub const VP9_WEBM: &str = "vp9_webm";
    pub const ALPHA_PRORES_4444: &str = "alpha_prores_4444";
    pub const ALPHA_PNG_MOV: &str = "alpha_png_mov";
    pub const ALPHA_VP9_WEBM: &str = "alpha_vp9_webm";
    pub const TALKING_HEAD: &str = "talking_head";
    pub const GREEN_SCREEN: &str = "green_screen";
    pub const GREEN_SCREEN_MATTE: &str = "green_screen_matte";
    pub const SHAKY: &str = "shaky_handheld";
    pub const SCENE_CUTS: &str = "scene_cuts";
    pub const LONG_GOP: &str = "long_gop";
    pub const HDV_ANAMORPHIC: &str = "hdv_anamorphic";
    pub const TWO_AUDIO_STREAMS: &str = "two_audio_streams";
    pub const CAM_A: &str = "multicam_a_wide";
    pub const CAM_B: &str = "multicam_b_left";
    pub const CAM_C: &str = "multicam_c_right";
    pub const CAM_D: &str = "multicam_d_phone";
    pub const CAMS: [&str; 4] = [CAM_A, CAM_B, CAM_C, CAM_D];
    pub const STILL_4K_PNG: &str = "still_4k_png";
    pub const STILL_VERTICAL_JPG: &str = "still_vertical_jpg";
    pub const STILL_ALPHA_PNG: &str = "still_alpha_png";
    pub const STILL_WEBP: &str = "still_webp";
    pub const STILL_AVIF: &str = "still_avif";
    pub const PHOTO_HEIC: &str = "photo_heic";
    pub const PHOTO_EXIF_ROTATED: &str = "photo_exif_rotated";
    pub const TALKING_HEAD_VOICE: &str = "talking_head_voice";
    pub const MUSIC_120_WAV: &str = "music_120_wav";
    pub const MUSIC_120_MP3: &str = "music_120_mp3";
    pub const MUSIC_120_FLAC: &str = "music_120_flac";
    pub const MUSIC_128_M4A: &str = "music_128_m4a";
    pub const REFERENCE_TONES: &str = "reference_tones";
    pub const SURROUND_51: &str = "surround_51";
}

/// Path of a library file for a test, or skip the test (print why and `return`) when the
/// library or that file isn't on this machine.
///
/// ```ignore
/// #[test]
/// fn decodes_iphone_hevc() {
///     let path = razor_testkit::require_media!(razor_testkit::id::IPHONE_HEVC_4K_VERTICAL);
///     // ... open `path`
/// }
/// ```
#[macro_export]
macro_rules! require_media {
    ($id:expr) => {
        match $crate::media_path($id) {
            Some(p) => p,
            None => {
                eprintln!(
                    "skipped: test media `{}` isn't on this machine (library root {}; set RAZOR_TEST_LIBRARY, or build it with crates/razor-testkit/gen/generate.sh)",
                    $id,
                    $crate::library::root().display()
                );
                return;
            }
        }
    };
}
