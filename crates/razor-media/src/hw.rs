//! Hardware decoding through D3D11VA (Windows). Frames decode on the GPU's video block and
//! come back to system memory as NV12 or P010, so the rest of the pipeline is unchanged.
//! Any failure (no device, unsupported codec or profile, a driver error mid-stream) falls back
//! to software decoding without the caller noticing.

use ffmpeg_next::ffi;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Which decoder to use.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum HwDecode {
    /// Software only.
    Off,
    /// D3D11VA for H.264 on Windows (the R7's video block handles it up to 1080p and beyond),
    /// software for everything else.
    #[default]
    Auto,
    /// Try D3D11VA for every codec the driver accepts, on the given adapter (0 is the
    /// primary GPU).
    D3d11va { adapter: u32 },
}

pub(crate) struct HwDevice {
    pub(crate) buf: *mut ffi::AVBufferRef,
}

// FFmpeg's D3D11 device context guards the immediate context with its own lock.
unsafe impl Send for HwDevice {}
unsafe impl Sync for HwDevice {}

impl Drop for HwDevice {
    fn drop(&mut self) {
        unsafe { ffi::av_buffer_unref(&mut self.buf) };
    }
}

static DEVICES: OnceLock<Mutex<HashMap<u32, Option<Arc<HwDevice>>>>> = OnceLock::new();

/// Shared D3D11VA device for an adapter, created once. None when it can't be created (the
/// failure is remembered so we don't retry on every open).
pub(crate) fn d3d11_device(adapter: u32) -> Option<Arc<HwDevice>> {
    if !cfg!(windows) {
        return None;
    }
    let map = DEVICES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut m = map.lock();
    m.entry(adapter)
        .or_insert_with(|| {
            crate::util::ensure_init();
            let name = std::ffi::CString::new(adapter.to_string()).unwrap();
            let mut buf: *mut ffi::AVBufferRef = std::ptr::null_mut();
            let r = unsafe {
                ffi::av_hwdevice_ctx_create(
                    &mut buf,
                    ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
                    name.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            (r >= 0 && !buf.is_null()).then(|| Arc::new(HwDevice { buf }))
        })
        .clone()
}

/// Does this decoder support D3D11VA through a device context?
pub(crate) fn codec_supports_d3d11(codec: *const ffi::AVCodec) -> bool {
    let mut i = 0;
    loop {
        let cfg = unsafe { ffi::avcodec_get_hw_config(codec, i) };
        if cfg.is_null() {
            return false;
        }
        let c = unsafe { &*cfg };
        if c.device_type == ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA
            && c.methods & ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32 != 0
        {
            return true;
        }
        i += 1;
    }
}

/// `AVCodecContext.get_format` callback: take D3D11 when offered, else the first software
/// format. FFmpeg calls it again without D3D11 if hardware init fails, which is the fallback.
pub(crate) unsafe extern "C" fn get_format_d3d11(
    _ctx: *mut ffi::AVCodecContext,
    fmts: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    unsafe {
        let mut p = fmts;
        let mut first_sw = ffi::AVPixelFormat::AV_PIX_FMT_NONE;
        while *p != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            if *p == ffi::AVPixelFormat::AV_PIX_FMT_D3D11 {
                return *p;
            }
            if first_sw == ffi::AVPixelFormat::AV_PIX_FMT_NONE {
                let d = ffi::av_pix_fmt_desc_get(*p);
                if !d.is_null() && (*d).flags as i32 & ffi::AV_PIX_FMT_FLAG_HWACCEL == 0 {
                    first_sw = *p;
                }
            }
            p = p.add(1);
        }
        first_sw
    }
}
