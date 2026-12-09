//! An opened media file (`AVFormatContext`) with the stream lookups probe and the decoders
//! share, including the common time origin that keeps audio and video in sync.

use crate::util::{check, cstr, ensure_init, path_cstring, ts_to_time};
use anyhow::{Result, anyhow};
use ffmpeg_next::ffi;
use razor_core::Time;
use std::path::Path;

pub(crate) struct Input {
    pub(crate) ctx: *mut ffi::AVFormatContext,
}

// The context is only used by the thread that owns the decoder holding it.
unsafe impl Send for Input {}

impl Input {
    pub(crate) fn open(path: &Path) -> Result<Input> {
        ensure_init();
        let c = path_cstring(path)?;
        let mut ctx: *mut ffi::AVFormatContext = std::ptr::null_mut();
        unsafe {
            check(
                ffi::avformat_open_input(&mut ctx, c.as_ptr(), std::ptr::null(), std::ptr::null_mut()),
                &format!("open {}", path.display()),
            )?;
            let input = Input { ctx };
            check(ffi::avformat_find_stream_info(ctx, std::ptr::null_mut()), "find stream info")?;
            Ok(input)
        }
    }

    pub(crate) fn nb_streams(&self) -> usize {
        unsafe { (*self.ctx).nb_streams as usize }
    }

    pub(crate) fn stream(&self, i: usize) -> *mut ffi::AVStream {
        assert!(i < self.nb_streams());
        unsafe { *(*self.ctx).streams.add(i) }
    }

    pub(crate) fn par(&self, i: usize) -> &ffi::AVCodecParameters {
        unsafe { &*(*self.stream(i)).codecpar }
    }

    pub(crate) fn time_base(&self, i: usize) -> ffi::AVRational {
        unsafe { (*self.stream(i)).time_base }
    }

    pub(crate) fn is_attached_pic(&self, i: usize) -> bool {
        unsafe { (*self.stream(i)).disposition & ffi::AV_DISPOSITION_ATTACHED_PIC != 0 }
    }

    /// Best video stream that is real video (not cover art).
    pub(crate) fn best_video(&self) -> Option<usize> {
        let best = unsafe {
            ffi::av_find_best_stream(self.ctx, ffi::AVMediaType::AVMEDIA_TYPE_VIDEO, -1, -1, std::ptr::null_mut(), 0)
        };
        if best >= 0 && !self.is_attached_pic(best as usize) {
            return Some(best as usize);
        }
        (0..self.nb_streams())
            .find(|&i| self.par(i).codec_type == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO && !self.is_attached_pic(i))
    }

    pub(crate) fn best_audio(&self) -> Option<usize> {
        let best = unsafe {
            ffi::av_find_best_stream(self.ctx, ffi::AVMediaType::AVMEDIA_TYPE_AUDIO, -1, -1, std::ptr::null_mut(), 0)
        };
        if best >= 0 { Some(best as usize) } else { None }
    }

    pub(crate) fn audio_streams(&self) -> Vec<usize> {
        (0..self.nb_streams()).filter(|&i| self.par(i).codec_type == ffi::AVMediaType::AVMEDIA_TYPE_AUDIO).collect()
    }

    /// Source time zero for every stream of this file: the first video frame's timestamp (or
    /// the first audio sample's in an audio-only file). Audio and video both measure from it,
    /// so they stay in sync even when a file starts at a non-zero timestamp.
    pub(crate) fn origin(&self) -> Time {
        let pick = self.best_video().or_else(|| self.best_audio());
        if let Some(i) = pick {
            let st = unsafe { (*self.stream(i)).start_time };
            if st != ffi::AV_NOPTS_VALUE {
                return ts_to_time(st, self.time_base(i));
            }
        }
        Time::ZERO
    }

    /// Origin as a timestamp of stream `i`.
    pub(crate) fn origin_ts(&self, i: usize) -> i64 {
        crate::util::time_to_ts(self.origin(), self.time_base(i))
    }

    pub(crate) fn format_names(&self) -> String {
        unsafe { cstr((*(*self.ctx).iformat).name) }
    }

    pub(crate) fn tag(&self, key: &str) -> Option<String> {
        unsafe { dict_get((*self.ctx).metadata, key) }
    }

    pub(crate) fn stream_tag(&self, i: usize, key: &str) -> Option<String> {
        unsafe { dict_get((*self.stream(i)).metadata, key) }
    }

    /// Total length from the container, measured from `origin`.
    pub(crate) fn duration(&self) -> Option<Time> {
        let (dur, start) = unsafe { ((*self.ctx).duration, (*self.ctx).start_time) };
        if dur == ffi::AV_NOPTS_VALUE || dur <= 0 {
            return None;
        }
        let us = ffi::AVRational { num: 1, den: ffi::AV_TIME_BASE };
        let mut d = ts_to_time(dur, us);
        if start != ffi::AV_NOPTS_VALUE {
            let lead = self.origin() - ts_to_time(start, us);
            if lead > Time::ZERO {
                d = d - lead;
            }
        }
        Some(d)
    }

    /// Seek stream `stream` to the last keyframe at or before `ts` (stream timestamp).
    /// `max_ts` caps where the keyframe may be.
    pub(crate) fn seek_keyframe(&mut self, stream: usize, ts: i64, max_ts: i64) -> Result<()> {
        unsafe {
            let r = ffi::avformat_seek_file(self.ctx, stream as i32, i64::MIN, ts.min(max_ts), max_ts, 0);
            if r >= 0 {
                return Ok(());
            }
            // Some demuxers only implement the old API.
            let r2 = ffi::av_seek_frame(self.ctx, stream as i32, ts.min(max_ts), ffi::AVSEEK_FLAG_BACKWARD);
            if r2 >= 0 {
                return Ok(());
            }
            Err(anyhow!("seek failed: {}", crate::util::av_err(r)))
        }
    }

    /// Timestamp of the index keyframe at or before `ts`, when the container has an index.
    pub(crate) fn index_keyframe_before(&self, stream: usize, ts: i64) -> Option<i64> {
        unsafe {
            let e = ffi::avformat_index_get_entry_from_timestamp(self.stream(stream), ts, ffi::AVSEEK_FLAG_BACKWARD);
            if e.is_null() { None } else { Some((*e).timestamp) }
        }
    }

    pub(crate) fn has_index(&self, stream: usize) -> bool {
        unsafe { ffi::avformat_index_get_entries_count(self.stream(stream)) > 1 }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe { ffi::avformat_close_input(&mut self.ctx) };
    }
}

pub(crate) unsafe fn dict_get(d: *const ffi::AVDictionary, key: &str) -> Option<String> {
    let k = std::ffi::CString::new(key).ok()?;
    let e = unsafe { ffi::av_dict_get(d, k.as_ptr(), std::ptr::null(), 0) };
    if e.is_null() {
        return None;
    }
    let v = cstr(unsafe { (*e).value });
    (!v.is_empty()).then_some(v)
}

/// Degrees clockwise to display upright, from a stream's display matrix side data.
pub(crate) fn stream_rotation(par: &ffi::AVCodecParameters) -> i32 {
    unsafe {
        let sd = ffi::av_packet_side_data_get(
            par.coded_side_data,
            par.nb_coded_side_data,
            ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        );
        if sd.is_null() || (*sd).size < 36 {
            return 0;
        }
        let theta = ffi::av_display_rotation_get((*sd).data as *const i32);
        rotation_from_ccw(theta)
    }
}

/// `av_display_rotation_get` returns counter-clockwise degrees; we store clockwise degrees
/// snapped to a quarter turn.
pub(crate) fn rotation_from_ccw(theta: f64) -> i32 {
    if !theta.is_finite() {
        return 0;
    }
    let cw = -theta;
    (((cw / 90.0).round() as i32) * 90).rem_euclid(360)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rotation_snaps() {
        use super::rotation_from_ccw as r;
        assert_eq!(r(-90.0), 90);
        assert_eq!(r(90.0), 270);
        assert_eq!(r(180.0), 180);
        assert_eq!(r(-180.0), 180);
        assert_eq!(r(0.0), 0);
        assert_eq!(r(-89.99), 90);
        assert_eq!(r(f64::NAN), 0);
    }
}
