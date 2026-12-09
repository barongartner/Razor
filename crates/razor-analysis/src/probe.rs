//! A small FFmpeg probe that fills `razor_core::MediaInfo`, for this crate's tests and the
//! `analyze` example. The app gets `MediaInfo` from razor-media; this exists so analysis can
//! be exercised on real files without it.

use crate::audio::init;
use anyhow::{Context as _, Result};
use ffmpeg_next as ff;
use razor_core::{AudioInfo, MediaId, MediaInfo, MediaItem, MediaKind, Rate, Sar, Time, VideoInfo};
use std::path::Path;

pub fn probe(path: impl AsRef<Path>) -> Result<MediaInfo> {
    init();
    let path = path.as_ref();
    let ictx = ff::format::input(path).with_context(|| format!("open {}", path.display()))?;
    let dur = ictx.duration();
    let mut video = None;
    let mut audio = Vec::new();
    for st in ictx.streams() {
        let par = st.parameters();
        match par.medium() {
            ff::media::Type::Video if video.is_none() => {
                let p = unsafe { &*par.as_ptr() };
                if p.codec_id == ff::ffi::AVCodecID::AV_CODEC_ID_MJPEG && st.disposition().contains(ff::format::stream::Disposition::ATTACHED_PIC) {
                    continue;
                }
                let rotation = unsafe {
                    let sd = ff::ffi::av_packet_side_data_get(p.coded_side_data, p.nb_coded_side_data, ff::ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX);
                    if sd.is_null() {
                        0
                    } else {
                        let ccw = ff::ffi::av_display_rotation_get((*sd).data as *const i32);
                        if ccw.is_nan() { 0 } else { (-ccw.round() as i32).rem_euclid(360) }
                    }
                };
                let q = |r: ff::Rational| if r.numerator() > 0 && r.denominator() > 0 { f64::from(r) } else { 0.0 };
                let fps = q(st.avg_frame_rate());
                let base = q(st.rate());
                // Phones: the average and the base rate disagree on variable rate footage.
                let vfr = fps > 0.0 && base > 0.0 && (fps - base).abs() / base > 0.01;
                let sar = {
                    // The stream's pixel shape, else the codec's (0:1 means not set).
                    let sr = unsafe { (*st.as_ptr()).sample_aspect_ratio };
                    let r = if sr.num > 0 && sr.den > 0 { sr } else { p.sample_aspect_ratio };
                    if r.num > 0 && r.den > 0 { Sar::new(r.num as u32, r.den as u32) } else { Sar::SQUARE }
                };
                let fmt: ff::format::Pixel = unsafe { std::mem::transmute::<i32, ff::ffi::AVPixelFormat>(p.format) }.into();
                let desc = fmt.descriptor();
                let bit_depth = desc.map(|d| unsafe { (*d.as_ptr()).comp[0].depth as u8 }).unwrap_or(8);
                let name = |s: *const std::os::raw::c_char| if s.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(s) }.to_string_lossy().into_owned() };
                video = Some(VideoInfo {
                    width: p.width as u32,
                    height: p.height as u32,
                    rate: if fps > 0.0 { Rate::from_f64(fps) } else { Rate::FPS_30 },
                    rotation,
                    codec: ff::codec::decoder::find(par.id()).map(|c| c.name().to_string()).unwrap_or_default(),
                    pix_fmt: desc.map(|d| d.name().to_string()).unwrap_or_default(),
                    bit_depth,
                    has_alpha: desc.map(|d| d.nb_components() == 4 || d.nb_components() == 2).unwrap_or(false),
                    color_primaries: name(unsafe { ff::ffi::av_color_primaries_name(p.color_primaries) }),
                    color_transfer: name(unsafe { ff::ffi::av_color_transfer_name(p.color_trc) }),
                    color_matrix: name(unsafe { ff::ffi::av_color_space_name(p.color_space) }),
                    full_range: p.color_range == ff::ffi::AVColorRange::AVCOL_RANGE_JPEG,
                    stream_index: st.index() as u32,
                    sar,
                    vfr,
                    avg_fps: fps,
                    max_fps: if vfr { base.max(fps) } else { 0.0 },
                });
            }
            ff::media::Type::Audio => {
                let p = unsafe { &*par.as_ptr() };
                audio.push(AudioInfo {
                    stream_index: st.index() as u32,
                    sample_rate: p.sample_rate as u32,
                    channels: p.ch_layout.nb_channels as u16,
                    codec: ff::codec::decoder::find(par.id()).map(|c| c.name().to_string()).unwrap_or_default(),
                });
            }
            _ => {}
        }
    }
    let still = video.is_some() && audio.is_empty() && dur <= 0;
    let kind = if still {
        MediaKind::Image
    } else if video.is_some() {
        MediaKind::Video
    } else {
        MediaKind::Audio
    };
    Ok(MediaInfo {
        kind,
        duration: if still { Time::MAX } else { Time::from_secs(dur.max(0) as f64 / ff::ffi::AV_TIME_BASE as f64) },
        video,
        audio,
        container: ictx.format().name().to_string(),
        creation_time: None,
        timecode: None,
        file_size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
    })
}

/// A bin item for a file, as the app would make on import.
pub fn media_item(id: u64, path: impl AsRef<Path>) -> Result<MediaItem> {
    let path = path.as_ref();
    let info = probe(path)?;
    Ok(MediaItem {
        id: MediaId(id),
        path: path.to_string_lossy().into_owned(),
        name: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        bin: None,
        info,
        proxy: None,
        label: Default::default(),
        rating: Default::default(),
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: Vec::new(),
        audio_role: None,
    })
}
