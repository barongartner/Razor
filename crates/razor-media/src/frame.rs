//! `VideoFrame`, the CPU frame every decoder hands out, plus the pooled buffers behind it and
//! the converters that turn odd pixel formats into the layouts the renderer understands.
//! The full contract is documented at the top of `lib.rs`.

use crate::util::{check, fnv1a};
use anyhow::{Result, anyhow};
use ffmpeg_next::ffi;
use razor_core::{Rate, Time};
use std::fmt;
use std::sync::Arc;

/// How the pixels of a frame sit in memory. Every frame is one of these; decoders convert
/// anything else (with swscale) before handing it out.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PixelLayout {
    /// 8-bit planar Y, U, V. Chroma is half width and half height.
    Yuv420p,
    /// 8-bit planar Y, U, V. Chroma is half width, full height.
    Yuv422p,
    /// 8-bit planar Y, U, V, all full size.
    Yuv444p,
    /// 16-bit little-endian planar Y, U, V (4:2:0). Values sit in the LOW `bit_depth` bits
    /// (yuv420p10le: 0..1023). Multiply a unorm16 read by `VideoFrame::sample_scale`.
    Yuv420p16,
    /// As `Yuv420p16`, 4:2:2.
    Yuv422p16,
    /// As `Yuv420p16`, 4:4:4.
    Yuv444p16,
    /// 8-bit Y plane, then one plane of interleaved U,V at half width and half height.
    Nv12,
    /// 16-bit little-endian Y plane, then interleaved U,V at half size. Values sit in the HIGH
    /// bits (P010: 10 significant bits shifted left by 6), so a unorm16 read is already 0..1.
    P010,
    /// 8-bit packed R,G,B,A, straight (not premultiplied) alpha.
    Rgba,
    /// 8-bit packed B,G,R,A, straight alpha.
    Bgra,
    /// 8-bit single plane of luma.
    Gray,
    /// 16-bit little-endian luma, value in the low `bit_depth` bits.
    Gray16,
}

/// Texel format of one plane, named after the wgpu format it uploads to.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PlaneFormat {
    /// `R8Unorm`
    R8,
    /// `Rg8Unorm` (interleaved chroma)
    Rg8,
    /// `Rgba8Unorm`
    Rgba8,
    /// `Bgra8Unorm`
    Bgra8,
    /// `R16Unorm`
    R16,
    /// `Rg16Unorm` (interleaved 16-bit chroma)
    Rg16,
}

impl PlaneFormat {
    pub fn bytes_per_texel(self) -> usize {
        match self {
            PlaneFormat::R8 => 1,
            PlaneFormat::Rg8 | PlaneFormat::R16 => 2,
            PlaneFormat::Rgba8 | PlaneFormat::Bgra8 | PlaneFormat::Rg16 => 4,
        }
    }
}

impl PixelLayout {
    pub fn plane_count(self) -> usize {
        use PixelLayout::*;
        match self {
            Yuv420p | Yuv422p | Yuv444p | Yuv420p16 | Yuv422p16 | Yuv444p16 => 3,
            Nv12 | P010 => 2,
            Rgba | Bgra | Gray | Gray16 => 1,
        }
    }

    pub fn plane_format(self, plane: usize) -> PlaneFormat {
        use PixelLayout::*;
        match (self, plane) {
            (Yuv420p | Yuv422p | Yuv444p | Gray, _) => PlaneFormat::R8,
            (Yuv420p16 | Yuv422p16 | Yuv444p16 | Gray16, _) => PlaneFormat::R16,
            (Nv12, 0) => PlaneFormat::R8,
            (Nv12, _) => PlaneFormat::Rg8,
            (P010, 0) => PlaneFormat::R16,
            (P010, _) => PlaneFormat::Rg16,
            (Rgba, _) => PlaneFormat::Rgba8,
            (Bgra, _) => PlaneFormat::Bgra8,
        }
    }

    /// (x, y) chroma subsampling shift: (1, 1) for 4:2:0.
    pub fn chroma_shift(self) -> (u32, u32) {
        use PixelLayout::*;
        match self {
            Yuv420p | Yuv420p16 | Nv12 | P010 => (1, 1),
            Yuv422p | Yuv422p16 => (1, 0),
            _ => (0, 0),
        }
    }

    /// Size in texels of `plane` for a `width` x `height` frame. Odd sizes round up.
    pub fn plane_size(self, plane: usize, width: u32, height: u32) -> (u32, u32) {
        if plane == 0 {
            return (width, height);
        }
        let (sx, sy) = self.chroma_shift();
        ((width + (1 << sx) - 1) >> sx, (height + (1 << sy) - 1) >> sy)
    }

    pub fn is_yuv(self) -> bool {
        !matches!(self, PixelLayout::Rgba | PixelLayout::Bgra | PixelLayout::Gray | PixelLayout::Gray16)
    }

    pub fn has_alpha(self) -> bool {
        matches!(self, PixelLayout::Rgba | PixelLayout::Bgra)
    }

    pub(crate) fn av_format(self) -> ffi::AVPixelFormat {
        use PixelLayout::*;
        use ffi::AVPixelFormat::*;
        match self {
            Yuv420p => AV_PIX_FMT_YUV420P,
            Yuv422p => AV_PIX_FMT_YUV422P,
            Yuv444p => AV_PIX_FMT_YUV444P,
            Yuv420p16 => AV_PIX_FMT_YUV420P16LE,
            Yuv422p16 => AV_PIX_FMT_YUV422P16LE,
            Yuv444p16 => AV_PIX_FMT_YUV444P16LE,
            Nv12 => AV_PIX_FMT_NV12,
            P010 => AV_PIX_FMT_P010LE,
            Rgba => AV_PIX_FMT_RGBA,
            Bgra => AV_PIX_FMT_BGRA,
            Gray => AV_PIX_FMT_GRAY8,
            Gray16 => AV_PIX_FMT_GRAY16LE,
        }
    }
}

/// YUV to RGB matrix.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020Ncl,
    /// The planes already are R, G, B (no conversion).
    Rgb,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Primaries {
    Bt709,
    Bt601,
    Bt2020,
    DisplayP3,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Transfer {
    /// BT.709 / BT.601 / BT.2020 SDR camera curve.
    Bt709,
    Srgb,
    /// HDR10 / Dolby Vision base layer (SMPTE ST 2084).
    Pq,
    /// iPhone HDR video (ARIB STD-B67).
    Hlg,
    Linear,
}

/// Color description of a frame. Unspecified tags are filled with the usual guess (BT.601
/// for SD, BT.709 otherwise, sRGB for RGB images), so these are always usable as-is.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ColorInfo {
    pub matrix: Matrix,
    pub primaries: Primaries,
    pub transfer: Transfer,
    /// Full range (0..255) instead of limited (16..235 luma).
    pub full_range: bool,
}

impl ColorInfo {
    pub(crate) fn from_av(
        spc: ffi::AVColorSpace,
        pri: ffi::AVColorPrimaries,
        trc: ffi::AVColorTransferCharacteristic,
        range: ffi::AVColorRange,
        layout: PixelLayout,
        height: u32,
        jpeg_fmt: bool,
    ) -> ColorInfo {
        use ffi::AVColorPrimaries::*;
        use ffi::AVColorSpace::*;
        use ffi::AVColorTransferCharacteristic::*;
        let sd = height <= 576;
        let rgb = !layout.is_yuv();
        let matrix = if rgb {
            Matrix::Rgb
        } else {
            match spc {
                AVCOL_SPC_BT709 => Matrix::Bt709,
                AVCOL_SPC_BT470BG | AVCOL_SPC_SMPTE170M | AVCOL_SPC_FCC | AVCOL_SPC_SMPTE240M => Matrix::Bt601,
                AVCOL_SPC_BT2020_NCL | AVCOL_SPC_BT2020_CL => Matrix::Bt2020Ncl,
                AVCOL_SPC_RGB => Matrix::Rgb,
                _ if sd => Matrix::Bt601,
                _ => Matrix::Bt709,
            }
        };
        let primaries = match pri {
            AVCOL_PRI_BT709 => Primaries::Bt709,
            AVCOL_PRI_BT470BG | AVCOL_PRI_SMPTE170M | AVCOL_PRI_SMPTE240M => Primaries::Bt601,
            AVCOL_PRI_BT2020 => Primaries::Bt2020,
            AVCOL_PRI_SMPTE432 | AVCOL_PRI_SMPTE431 => Primaries::DisplayP3,
            _ if sd && !rgb => Primaries::Bt601,
            _ => Primaries::Bt709,
        };
        let transfer = match trc {
            AVCOL_TRC_SMPTE2084 => Transfer::Pq,
            AVCOL_TRC_ARIB_STD_B67 => Transfer::Hlg,
            AVCOL_TRC_LINEAR => Transfer::Linear,
            AVCOL_TRC_IEC61966_2_1 => Transfer::Srgb,
            AVCOL_TRC_UNSPECIFIED | AVCOL_TRC_RESERVED0 | AVCOL_TRC_RESERVED if rgb => Transfer::Srgb,
            _ => Transfer::Bt709,
        };
        let full_range = rgb || jpeg_fmt || range == ffi::AVColorRange::AVCOL_RANGE_JPEG;
        ColorInfo { matrix, primaries, transfer, full_range }
    }
}

/// Owns one reference to an `AVFrame` whose buffers come from a pool (FFmpeg's decoder pool,
/// or a `FramePool` here), so dropping the last `VideoFrame` hands the pixels back for reuse.
pub(crate) struct FrameData {
    frame: *mut ffi::AVFrame,
}

// AVFrame buffers are reference counted with atomics and never written after the decoder
// outputs them, so sharing read access between threads is sound.
unsafe impl Send for FrameData {}
unsafe impl Sync for FrameData {}

impl FrameData {
    /// Takes ownership of `frame` (allocated with `av_frame_alloc`).
    pub(crate) unsafe fn from_raw(frame: *mut ffi::AVFrame) -> FrameData {
        FrameData { frame }
    }
    pub(crate) fn as_ptr(&self) -> *const ffi::AVFrame {
        self.frame
    }
}

impl Drop for FrameData {
    fn drop(&mut self) {
        unsafe { ffi::av_frame_free(&mut self.frame) };
    }
}

/// One decoded picture in CPU memory. Cheap to clone (the pixels are shared). See the crate
/// docs for the exact memory layout.
#[derive(Clone)]
pub struct VideoFrame {
    /// Source time of the frame's first instant. Time zero is the media's first frame.
    pub pts: Time,
    /// How long the frame is shown: until the next frame's pts.
    pub duration: Time,
    /// `pts.frame_round(rate)`: the frame number used by `FrameCache` keys.
    pub index: i64,
    /// Nominal rate of the stream (the same `Rate` `probe` reports).
    pub rate: Rate,
    /// Stored (coded) size, before rotation.
    pub width: u32,
    pub height: u32,
    pub layout: PixelLayout,
    /// Significant bits per sample: 8, 10, 12 or 16.
    pub bit_depth: u8,
    pub color: ColorInfo,
    /// Degrees clockwise to turn the picture to show it upright (0, 90, 180, 270).
    pub rotation: i32,
    pub keyframe: bool,
    /// Decoded from a proxy file rather than the original.
    pub from_proxy: bool,
    pub(crate) data: Arc<FrameData>,
}

/// A borrowed plane.
#[derive(Copy, Clone)]
pub struct Plane<'a> {
    /// `stride * height` bytes; each row starts `stride` bytes after the previous one.
    pub data: &'a [u8],
    pub stride: usize,
    /// Size in texels (see `PlaneFormat`).
    pub width: u32,
    pub height: u32,
    pub format: PlaneFormat,
}

impl<'a> Plane<'a> {
    /// The meaningful bytes of row `y` (no stride padding).
    pub fn row(&self, y: u32) -> &'a [u8] {
        let start = y as usize * self.stride;
        &self.data[start..start + self.width as usize * self.format.bytes_per_texel()]
    }
}

impl VideoFrame {
    pub(crate) fn raw(&self) -> &ffi::AVFrame {
        unsafe { &*self.data.as_ptr() }
    }

    pub fn plane_count(&self) -> usize {
        self.layout.plane_count()
    }

    pub fn plane(&self, i: usize) -> Plane<'_> {
        assert!(i < self.plane_count(), "plane {i} out of range for {:?}", self.layout);
        let f = self.raw();
        let (w, h) = self.layout.plane_size(i, self.width, self.height);
        let stride = f.linesize[i] as usize;
        let len = stride * h as usize;
        // SAFETY: the buffer behind data[i] holds at least linesize * rows bytes for every
        // plane (FFmpeg allocates whole rows plus padding), and it lives as long as `self.data`.
        let data = unsafe { std::slice::from_raw_parts(f.data[i] as *const u8, len) };
        Plane { data, stride, width: w, height: h, format: self.layout.plane_format(i) }
    }

    pub fn planes(&self) -> impl Iterator<Item = Plane<'_>> {
        (0..self.plane_count()).map(move |i| self.plane(i))
    }

    /// Bytes of pixel memory this frame keeps alive (what `FrameCache` budgets).
    pub fn byte_size(&self) -> usize {
        self.planes().map(|p| p.data.len()).sum()
    }

    /// Upright size after rotation.
    pub fn display_size(&self) -> (u32, u32) {
        if self.rotation.rem_euclid(180) == 90 { (self.height, self.width) } else { (self.width, self.height) }
    }

    /// Multiply a unorm16 texel read by this to get 0..1 (only `Yuv4xxp16`/`Gray16` with fewer
    /// than 16 significant bits need it; everything else is 1.0).
    pub fn sample_scale(&self) -> f32 {
        match self.layout {
            PixelLayout::Yuv420p16 | PixelLayout::Yuv422p16 | PixelLayout::Yuv444p16 | PixelLayout::Gray16 => {
                65535.0 / ((1u32 << self.bit_depth.min(16)) - 1) as f32
            }
            _ => 1.0,
        }
    }

    /// Hash of the visible pixels (stride padding ignored). Two decodes of the same frame give
    /// the same hash; tests use it to compare seeks with sequential decoding.
    pub fn pixel_hash(&self) -> u64 {
        let mut h = 0u64;
        for p in self.planes() {
            for y in 0..p.height {
                h = h.rotate_left(5) ^ fnv1a(p.row(y));
            }
        }
        h
    }

    /// A frame of `layout` filled with zeros (black for RGB, green-ish for YUV). For tests and
    /// placeholders; allocates.
    pub fn blank(layout: PixelLayout, width: u32, height: u32, pts: Time, duration: Time, rate: Rate) -> Result<VideoFrame> {
        let pool = FramePool::new(layout.av_format(), width as i32, height as i32)?;
        let raw = pool.get()?;
        let data = unsafe { FrameData::from_raw(raw) };
        unsafe {
            let f = &*data.as_ptr();
            for i in 0..layout.plane_count() {
                let (_, h) = layout.plane_size(i, width, height);
                std::ptr::write_bytes(f.data[i], 0, f.linesize[i] as usize * h as usize);
            }
        }
        let bit_depth = match layout {
            PixelLayout::Yuv420p16 | PixelLayout::Yuv422p16 | PixelLayout::Yuv444p16 | PixelLayout::Gray16 | PixelLayout::P010 => 16,
            _ => 8,
        };
        Ok(VideoFrame {
            pts,
            duration,
            index: pts.frame_round(rate),
            rate,
            width,
            height,
            layout,
            bit_depth,
            color: ColorInfo { matrix: if layout.is_yuv() { Matrix::Bt709 } else { Matrix::Rgb }, primaries: Primaries::Bt709, transfer: if layout.is_yuv() { Transfer::Bt709 } else { Transfer::Srgb }, full_range: !layout.is_yuv() },
            rotation: 0,
            keyframe: true,
            from_proxy: false,
            data: Arc::new(data),
        })
    }

    /// An `Rgba` frame holding `img` (straight alpha, sRGB). For tests and stills made in code.
    pub fn from_rgba(img: &image::RgbaImage, pts: Time, duration: Time, rate: Rate) -> Result<VideoFrame> {
        let f = VideoFrame::blank(PixelLayout::Rgba, img.width(), img.height(), pts, duration, rate)?;
        let row = img.width() as usize * 4;
        unsafe {
            let r = &*f.data.as_ptr();
            for y in 0..img.height() as usize {
                std::ptr::copy_nonoverlapping(img.as_raw()[y * row..].as_ptr(), r.data[0].add(y * r.linesize[0] as usize), row);
            }
        }
        Ok(f)
    }

    /// Converts to an upright RGBA image of exactly `width` x `height` (display orientation).
    /// For thumbnails, the AI `look` tool and tests, not for playback (the GPU converts there).
    pub fn to_rgba(&self, width: u32, height: u32) -> Result<image::RgbaImage> {
        RgbaConverter::default().convert(self, width, height)
    }
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("pts", &self.pts)
            .field("duration", &self.duration)
            .field("index", &self.index)
            .field("size", &(self.width, self.height))
            .field("layout", &self.layout)
            .field("bit_depth", &self.bit_depth)
            .field("rotation", &self.rotation)
            .field("keyframe", &self.keyframe)
            .field("from_proxy", &self.from_proxy)
            .finish()
    }
}

/// Fit a `w` x `h` picture inside `max_w` x `max_h`, keeping the aspect ratio (never zero).
pub fn fit_size(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let s = (max_w as f64 / w.max(1) as f64).min(max_h as f64 / h.max(1) as f64);
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

/// Map an FFmpeg pixel format to a layout we hand out as-is, with its bit depth.
pub(crate) fn native_layout(fmt: i32) -> Option<(PixelLayout, u8, bool)> {
    use ffi::AVPixelFormat::*;
    let f = |p: ffi::AVPixelFormat| p as i32;
    let r = match fmt {
        x if x == f(AV_PIX_FMT_YUV420P) => (PixelLayout::Yuv420p, 8, false),
        x if x == f(AV_PIX_FMT_YUVJ420P) => (PixelLayout::Yuv420p, 8, true),
        x if x == f(AV_PIX_FMT_YUV422P) => (PixelLayout::Yuv422p, 8, false),
        x if x == f(AV_PIX_FMT_YUVJ422P) => (PixelLayout::Yuv422p, 8, true),
        x if x == f(AV_PIX_FMT_YUV444P) => (PixelLayout::Yuv444p, 8, false),
        x if x == f(AV_PIX_FMT_YUVJ444P) => (PixelLayout::Yuv444p, 8, true),
        x if x == f(AV_PIX_FMT_YUV420P10LE) => (PixelLayout::Yuv420p16, 10, false),
        x if x == f(AV_PIX_FMT_YUV420P12LE) => (PixelLayout::Yuv420p16, 12, false),
        x if x == f(AV_PIX_FMT_YUV420P16LE) => (PixelLayout::Yuv420p16, 16, false),
        x if x == f(AV_PIX_FMT_YUV422P10LE) => (PixelLayout::Yuv422p16, 10, false),
        x if x == f(AV_PIX_FMT_YUV422P12LE) => (PixelLayout::Yuv422p16, 12, false),
        x if x == f(AV_PIX_FMT_YUV422P16LE) => (PixelLayout::Yuv422p16, 16, false),
        x if x == f(AV_PIX_FMT_YUV444P10LE) => (PixelLayout::Yuv444p16, 10, false),
        x if x == f(AV_PIX_FMT_YUV444P12LE) => (PixelLayout::Yuv444p16, 12, false),
        x if x == f(AV_PIX_FMT_YUV444P16LE) => (PixelLayout::Yuv444p16, 16, false),
        x if x == f(AV_PIX_FMT_NV12) => (PixelLayout::Nv12, 8, false),
        x if x == f(AV_PIX_FMT_P010LE) => (PixelLayout::P010, 10, false),
        x if x == f(AV_PIX_FMT_P016LE) => (PixelLayout::P010, 16, false),
        x if x == f(AV_PIX_FMT_RGBA) => (PixelLayout::Rgba, 8, false),
        x if x == f(AV_PIX_FMT_BGRA) => (PixelLayout::Bgra, 8, false),
        x if x == f(AV_PIX_FMT_GRAY8) => (PixelLayout::Gray, 8, false),
        x if x == f(AV_PIX_FMT_GRAY10LE) => (PixelLayout::Gray16, 10, false),
        x if x == f(AV_PIX_FMT_GRAY12LE) => (PixelLayout::Gray16, 12, false),
        x if x == f(AV_PIX_FMT_GRAY16LE) => (PixelLayout::Gray16, 16, false),
        _ => return None,
    };
    Some(r)
}

pub(crate) unsafe fn pix_fmt(fmt: i32) -> ffi::AVPixelFormat {
    // SAFETY: every value FFmpeg puts in AVFrame.format is a variant of the enum the bindings
    // were generated from.
    unsafe { std::mem::transmute::<i32, ffi::AVPixelFormat>(fmt) }
}

/// The layout an unsupported format converts to: RGBA when it has alpha or is RGB/paletted,
/// otherwise planar YUV with the same subsampling (16-bit when deeper than 8).
pub(crate) fn conversion_target(fmt: i32) -> PixelLayout {
    let desc = unsafe { ffi::av_pix_fmt_desc_get(pix_fmt(fmt)) };
    if desc.is_null() {
        return PixelLayout::Rgba;
    }
    let d = unsafe { &*desc };
    let flags = d.flags as i32;
    if flags & (ffi::AV_PIX_FMT_FLAG_ALPHA | ffi::AV_PIX_FMT_FLAG_RGB | ffi::AV_PIX_FMT_FLAG_PAL) != 0 {
        return PixelLayout::Rgba;
    }
    if d.nb_components < 3 {
        return if d.comp[0].depth > 8 { PixelLayout::Gray16 } else { PixelLayout::Gray };
    }
    let deep = d.comp[0].depth > 8;
    match (d.log2_chroma_w, d.log2_chroma_h, deep) {
        (1, 1, false) => PixelLayout::Yuv420p,
        (1, 1, true) => PixelLayout::Yuv420p16,
        (1, 0, false) => PixelLayout::Yuv422p,
        (1, 0, true) => PixelLayout::Yuv422p16,
        (_, _, false) => PixelLayout::Yuv444p,
        (_, _, true) => PixelLayout::Yuv444p16,
    }
}

/// Frames whose pixel memory comes from one `AVBufferPool`, so converting or downloading a
/// frame per tick never mallocs a whole picture.
pub(crate) struct FramePool {
    pool: *mut ffi::AVBufferPool,
    fmt: ffi::AVPixelFormat,
    width: i32,
    height: i32,
    linesize: [i32; 4],
    offsets: [usize; 4],
    planes: usize,
}

unsafe impl Send for FramePool {}

impl FramePool {
    pub(crate) fn new(fmt: ffi::AVPixelFormat, width: i32, height: i32) -> Result<FramePool> {
        unsafe {
            let mut ls = [0i32; 4];
            check(ffi::av_image_fill_linesizes(ls.as_mut_ptr(), fmt, width), "av_image_fill_linesizes")?;
            for l in ls.iter_mut() {
                *l = (*l + 63) & !63;
            }
            let ls_i = [ls[0] as isize, ls[1] as isize, ls[2] as isize, ls[3] as isize];
            let mut sizes = [0usize; 4];
            check(ffi::av_image_fill_plane_sizes(sizes.as_mut_ptr(), fmt, height, ls_i.as_ptr()), "av_image_fill_plane_sizes")?;
            let mut offsets = [0usize; 4];
            let mut total = 0usize;
            let mut planes = 0;
            for i in 0..4 {
                if sizes[i] == 0 {
                    break;
                }
                offsets[i] = total;
                total += (sizes[i] + 63) & !63;
                planes += 1;
            }
            // Room for SIMD over-reads past the last row.
            total += 64;
            let pool = ffi::av_buffer_pool_init(total, None);
            if pool.is_null() {
                return Err(anyhow!("av_buffer_pool_init failed"));
            }
            Ok(FramePool { pool, fmt, width, height, linesize: ls, offsets, planes })
        }
    }

    pub(crate) fn matches(&self, fmt: ffi::AVPixelFormat, width: i32, height: i32) -> bool {
        self.fmt == fmt && self.width == width && self.height == height
    }

    /// A fresh `AVFrame` with pooled buffers (caller owns it).
    pub(crate) fn get(&self) -> Result<*mut ffi::AVFrame> {
        unsafe {
            let buf = ffi::av_buffer_pool_get(self.pool);
            if buf.is_null() {
                return Err(anyhow!("frame pool out of memory"));
            }
            let f = ffi::av_frame_alloc();
            if f.is_null() {
                ffi::av_buffer_unref(&mut (buf as *mut _));
                return Err(anyhow!("av_frame_alloc failed"));
            }
            (*f).buf[0] = buf;
            for i in 0..self.planes {
                (*f).data[i] = (*buf).data.add(self.offsets[i]);
                (*f).linesize[i] = self.linesize[i];
            }
            (*f).format = self.fmt as i32;
            (*f).width = self.width;
            (*f).height = self.height;
            Ok(f)
        }
    }
}

impl Drop for FramePool {
    fn drop(&mut self) {
        // Buffers still out keep the pool alive until they come back.
        unsafe { ffi::av_buffer_pool_uninit(&mut self.pool) };
    }
}

// swscale flag values. FFmpeg 8 makes these an enum (`SwsFlags`), FFmpeg 7 (the render
// helper) has plain defines, so they're spelled out here to build against both.
pub(crate) const SWS_BICUBIC: i32 = 4;
pub(crate) const SWS_POINT: i32 = 0x10;

fn sws_colorspace(m: Matrix) -> i32 {
    match m {
        Matrix::Bt601 => ffi::SWS_CS_ITU601 as i32,
        Matrix::Bt2020Ncl => ffi::SWS_CS_BT2020 as i32,
        _ => ffi::SWS_CS_ITU709 as i32,
    }
}

/// swscale wrapper that reuses its context while the source and target stay the same.
pub(crate) struct Scaler {
    ctx: *mut ffi::SwsContext,
}

unsafe impl Send for Scaler {}

impl Default for Scaler {
    fn default() -> Self {
        Scaler { ctx: std::ptr::null_mut() }
    }
}

impl Scaler {
    /// Scale/convert `src` into `dst` (both allocated). `color` describes the source.
    pub(crate) unsafe fn run(&mut self, src: *const ffi::AVFrame, dst: *mut ffi::AVFrame, color: ColorInfo, flags: i32) -> Result<()> {
        unsafe {
            let s = &*src;
            let d = &*dst;
            self.ctx = ffi::sws_getCachedContext(
                self.ctx,
                s.width,
                s.height,
                pix_fmt(s.format),
                d.width,
                d.height,
                pix_fmt(d.format),
                flags,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if self.ctx.is_null() {
                return Err(anyhow!("swscale cannot convert format {} to {}", s.format, d.format));
            }
            let coefs = ffi::sws_getCoefficients(sws_colorspace(color.matrix));
            let dst_full = native_layout(d.format).map(|(l, _, _)| !l.is_yuv()).unwrap_or(true) || color.full_range;
            ffi::sws_setColorspaceDetails(self.ctx, coefs, color.full_range as i32, coefs, dst_full as i32, 0, 1 << 16, 1 << 16);
            ffi::sws_scale(
                self.ctx,
                s.data.as_ptr() as *const *const u8,
                s.linesize.as_ptr(),
                0,
                s.height,
                d.data.as_ptr(),
                d.linesize.as_ptr(),
            );
            Ok(())
        }
    }
}

impl Drop for Scaler {
    fn drop(&mut self) {
        unsafe { ffi::sws_freeContext(self.ctx) };
    }
}

/// Reusable converter from any `VideoFrame` to an upright RGBA image.
#[derive(Default)]
pub struct RgbaConverter {
    scaler: Scaler,
    pool: Option<FramePool>,
}

impl RgbaConverter {
    pub fn new() -> RgbaConverter {
        RgbaConverter::default()
    }

    /// Upright RGBA image of `width` x `height` (display orientation).
    pub fn convert(&mut self, frame: &VideoFrame, width: u32, height: u32) -> Result<image::RgbaImage> {
        let (sw, sh) = if frame.rotation.rem_euclid(180) == 90 { (height, width) } else { (width, height) };
        let fmt = ffi::AVPixelFormat::AV_PIX_FMT_RGBA;
        if !self.pool.as_ref().map(|p| p.matches(fmt, sw as i32, sh as i32)).unwrap_or(false) {
            self.pool = Some(FramePool::new(fmt, sw as i32, sh as i32)?);
        }
        let dst = self.pool.as_ref().unwrap().get()?;
        let out = unsafe { FrameData::from_raw(dst) };
        unsafe { self.scaler.run(frame.data.as_ptr(), dst, frame.color, SWS_BICUBIC)? };
        let mut img = image::RgbaImage::new(sw, sh);
        let d = unsafe { &*out.as_ptr() };
        let row = sw as usize * 4;
        for y in 0..sh as usize {
            let src = unsafe { std::slice::from_raw_parts(d.data[0].add(y * d.linesize[0] as usize), row) };
            img.as_mut()[y * row..(y + 1) * row].copy_from_slice(src);
        }
        Ok(match frame.rotation.rem_euclid(360) {
            90 => image::imageops::rotate90(&img),
            180 => image::imageops::rotate180(&img),
            270 => image::imageops::rotate270(&img),
            _ => img,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_sizes_round_up() {
        assert_eq!(PixelLayout::Yuv420p.plane_size(1, 641, 361), (321, 181));
        assert_eq!(PixelLayout::Yuv422p.plane_size(2, 640, 360), (320, 360));
        assert_eq!(PixelLayout::Nv12.plane_size(1, 1920, 1080), (960, 540));
        assert_eq!(PixelLayout::Nv12.plane_format(1), PlaneFormat::Rg8);
        assert_eq!(PixelLayout::P010.plane_format(1).bytes_per_texel(), 4);
    }

    #[test]
    fn fit() {
        assert_eq!(fit_size(1920, 1080, 160, 90), (160, 90));
        assert_eq!(fit_size(1080, 1920, 160, 90), (51, 90));
    }

    #[test]
    fn conversion_targets() {
        use ffi::AVPixelFormat::*;
        assert_eq!(conversion_target(AV_PIX_FMT_YUVA420P as i32), PixelLayout::Rgba);
        assert_eq!(conversion_target(AV_PIX_FMT_RGB24 as i32), PixelLayout::Rgba);
        assert_eq!(conversion_target(AV_PIX_FMT_YUYV422 as i32), PixelLayout::Yuv422p);
        assert_eq!(conversion_target(AV_PIX_FMT_YUV420P9LE as i32), PixelLayout::Yuv420p16);
        assert_eq!(conversion_target(AV_PIX_FMT_NV21 as i32), PixelLayout::Yuv420p);
    }

    #[test]
    fn pool_frames_have_planes() {
        let p = FramePool::new(ffi::AVPixelFormat::AV_PIX_FMT_NV12, 1920, 1080).unwrap();
        let f = p.get().unwrap();
        let d = unsafe { FrameData::from_raw(f) };
        let r = unsafe { &*d.as_ptr() };
        assert_eq!(r.linesize[0] % 64, 0);
        assert!(!r.data[1].is_null());
        assert!(r.data[2].is_null());
    }
}
