//! Hardware decoding through D3D11VA (Windows). Frames decode on a GPU's video block and come
//! back to system memory as NV12 or P010, so the rest of the pipeline is unchanged. Any failure
//! (no device, unsupported codec or profile, a driver error mid-stream) falls back to software
//! decoding without the caller noticing (`VideoDecoder::hw_error` says why).
//!
//! Measured on Baron's PC (1920x1200 H.264, 11.5 Mbps, 2026-12-08): Intel HD 4600 QuickSync
//! 118 fps at 0.7 ms CPU per frame, AMD R7 (UVD) 71 to 84 fps at 1.1 ms, NVIDIA GT 730 86 fps
//! at 3.2 ms, software 370 to 400 fps at 15 ms (8 threads). None of them decodes HEVC usefully
//! (the R7 and HD 4600 refuse it, the GT 730 is slower than software), so HEVC gets proxies.
//! `Auto` therefore uses QuickSync first, which also keeps the R7 free for the UI and preview.

use ffmpeg_next::ffi;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

pub const VENDOR_INTEL: u32 = 0x8086;
pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_NVIDIA: u32 = 0x10de;

/// Which decoder to use.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum HwDecode {
    /// Software only.
    Off,
    /// D3D11VA for H.264 on Windows, on the first GPU found of Intel, AMD, NVIDIA (in that
    /// order); software for everything else.
    #[default]
    Auto,
    /// Try D3D11VA for every codec the driver accepts, on the adapter with this DXGI index.
    D3d11va { adapter: u32 },
    /// Try D3D11VA for every codec the driver accepts, on the first adapter from this vendor
    /// (`VENDOR_INTEL`, `VENDOR_AMD`, `VENDOR_NVIDIA`).
    D3d11vaVendor { vendor_id: u32 },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DeviceKey {
    Adapter(u32),
    Vendor(u32),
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

static DEVICES: OnceLock<Mutex<HashMap<DeviceKey, Option<Arc<HwDevice>>>>> = OnceLock::new();

fn create(key: DeviceKey) -> Option<Arc<HwDevice>> {
    crate::util::ensure_init();
    let mut buf: *mut ffi::AVBufferRef = std::ptr::null_mut();
    let mut opts: *mut ffi::AVDictionary = std::ptr::null_mut();
    let device = match key {
        DeviceKey::Adapter(a) => Some(std::ffi::CString::new(a.to_string()).unwrap()),
        DeviceKey::Vendor(v) => {
            let k = std::ffi::CString::new("vendor_id").unwrap();
            let val = std::ffi::CString::new(format!("0x{v:04x}")).unwrap();
            unsafe { ffi::av_dict_set(&mut opts, k.as_ptr(), val.as_ptr(), 0) };
            None
        }
    };
    let r = unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut buf,
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
            device.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null()),
            opts,
            0,
        )
    };
    unsafe { ffi::av_dict_free(&mut opts) };
    (r >= 0 && !buf.is_null()).then(|| Arc::new(HwDevice { buf }))
}

/// Shared D3D11VA device, created once per key. None when it can't be created (the failure
/// is remembered so we don't retry on every open).
pub(crate) fn d3d11_device(key: DeviceKey) -> Option<Arc<HwDevice>> {
    if !cfg!(windows) {
        return None;
    }
    let map = DEVICES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut m = map.lock();
    m.entry(key).or_insert_with(|| create(key)).clone()
}

/// The device `Auto` uses: Intel, then AMD, then NVIDIA, then adapter 0.
pub(crate) fn auto_device() -> Option<Arc<HwDevice>> {
    [DeviceKey::Vendor(VENDOR_INTEL), DeviceKey::Vendor(VENDOR_AMD), DeviceKey::Vendor(VENDOR_NVIDIA), DeviceKey::Adapter(0)]
        .into_iter()
        .find_map(d3d11_device)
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
