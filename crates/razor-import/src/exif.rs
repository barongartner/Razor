//! The capture date out of a photo's EXIF, for JPEG and HEIC/HEIF/AVIF (ffprobe doesn't read
//! EXIF). Only the date is read; nothing else in the file is touched.

use crate::date::LocalDateTime;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// When the photo was taken, local to where it was taken. None when the file has no EXIF date.
pub fn capture_date(path: &Path) -> Option<LocalDateTime> {
    let mut f = File::open(path).ok()?;
    let mut head = vec![0u8; 256 << 10];
    let n = read_full(&mut f, &mut head).ok()?;
    head.truncate(n);
    if head.starts_with(&[0xFF, 0xD8]) {
        return tiff_date(jpeg_exif(&head)?);
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let tiff = heif_exif(&mut f, &head)?;
        return tiff_date(&tiff);
    }
    None
}

fn read_full(f: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// The TIFF block inside a JPEG's `Exif` APP1 segment.
fn jpeg_exif(d: &[u8]) -> Option<&[u8]> {
    let mut i = 2;
    while i + 4 <= d.len() {
        if d[i] != 0xFF {
            return None;
        }
        let marker = d[i + 1];
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            i += 2;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            return None; // image data starts: no EXIF before it
        }
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        let body = d.get(i + 4..i + 2 + len)?;
        if marker == 0xE1 && body.starts_with(b"Exif\0\0") {
            return Some(&body[6..]);
        }
        i += 2 + len;
    }
    None
}

struct Cursor<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.d.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    fn uint(&mut self, n: usize) -> Option<u64> {
        Some(self.take(n)?.iter().fold(0u64, |a, &b| a << 8 | b as u64))
    }
}

/// Child boxes of an ISO BMFF payload: (type, payload).
fn boxes(d: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut c = Cursor { d, p: 0 };
    while c.p + 8 <= d.len() {
        let start = c.p;
        let Some(size) = c.uint(4) else { break };
        let Some(t) = c.take(4) else { break };
        let t: [u8; 4] = t.try_into().unwrap();
        let (hdr, size) = match size {
            1 => match c.uint(8) {
                Some(s) => (16, s as usize),
                None => break,
            },
            0 => (8, d.len() - start),
            s => (8, s as usize),
        };
        if size < hdr || start + size > d.len() {
            break;
        }
        out.push((t, &d[start + hdr..start + size]));
        c.p = start + size;
    }
    out
}

/// The EXIF item of a HEIF file (iPhone HEIC): find it in `iinf`, locate it with `iloc`, read
/// it, and skip the 4-byte header offset in front of the TIFF block.
fn heif_exif(f: &mut File, head: &[u8]) -> Option<Vec<u8>> {
    let (_, meta) = boxes(head).into_iter().find(|(t, _)| t == b"meta")?;
    let meta = meta.get(4..)?; // version and flags
    let kids = boxes(meta);
    let iinf = kids.iter().find(|(t, _)| t == b"iinf")?.1;
    let mut c = Cursor { d: iinf, p: 0 };
    let v = c.uint(1)?;
    c.take(3)?;
    c.uint(if v == 0 { 2 } else { 4 })?;
    let mut exif_id = None;
    for (t, infe) in boxes(&iinf[c.p..]) {
        if &t != b"infe" {
            continue;
        }
        let mut c = Cursor { d: infe, p: 0 };
        let v = c.uint(1)?;
        c.take(3)?;
        if v < 2 {
            continue;
        }
        let id = c.uint(if v == 2 { 2 } else { 4 })?;
        c.uint(2)?;
        if c.take(4)? == b"Exif" {
            exif_id = Some(id);
            break;
        }
    }
    let exif_id = exif_id?;
    let iloc = kids.iter().find(|(t, _)| t == b"iloc")?.1;
    let idat = kids.iter().find(|(t, _)| t == b"idat").map(|x| x.1);
    let mut c = Cursor { d: iloc, p: 0 };
    let v = c.uint(1)?;
    c.take(3)?;
    let sizes = c.uint(1)?;
    let (off_size, len_size) = ((sizes >> 4) as usize, (sizes & 15) as usize);
    let sizes2 = c.uint(1)?;
    let base_size = (sizes2 >> 4) as usize;
    let index_size = if v == 1 || v == 2 { (sizes2 & 15) as usize } else { 0 };
    let count = c.uint(if v < 2 { 2 } else { 4 })?;
    for _ in 0..count {
        let id = c.uint(if v < 2 { 2 } else { 4 })?;
        let method = if v == 1 || v == 2 { c.uint(2)? & 15 } else { 0 };
        c.uint(2)?; // data reference index
        let base = c.uint(base_size)?;
        let extents = c.uint(2)?;
        let mut data = Vec::new();
        for _ in 0..extents {
            c.uint(index_size)?;
            let off = base + c.uint(off_size)?;
            let len = c.uint(len_size)?.min(4 << 20);
            if id != exif_id {
                continue;
            }
            if method == 1 {
                data.extend_from_slice(idat?.get(off as usize..(off + len) as usize)?);
            } else {
                f.seek(SeekFrom::Start(off)).ok()?;
                let mut b = vec![0u8; len as usize];
                f.read_exact(&mut b).ok()?;
                data.extend_from_slice(&b);
            }
        }
        if id == exif_id {
            let skip = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
            return data.get(4 + skip..).map(|s| s.to_vec());
        }
    }
    None
}

/// DateTimeOriginal (else DateTimeDigitized, else DateTime) from a TIFF block.
fn tiff_date(t: &[u8]) -> Option<LocalDateTime> {
    let le = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |p: usize| -> Option<u16> {
        let b: [u8; 2] = t.get(p..p + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |p: usize| -> Option<u32> {
        let b: [u8; 4] = t.get(p..p + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    // (tag, value offset or value, count) for every entry of the IFD at `p`.
    let ifd = |p: usize| -> Vec<(u16, u32, u32)> {
        let Some(n) = u16_at(p) else { return vec![] };
        (0..n as usize)
            .filter_map(|i| {
                let e = p + 2 + i * 12;
                Some((u16_at(e)?, u32_at(e + 8)?, u32_at(e + 4)?))
            })
            .collect()
    };
    let ascii = |off: u32, count: u32| -> Option<LocalDateTime> {
        let s = t.get(off as usize..(off as usize).checked_add(count as usize)?)?;
        LocalDateTime::parse_exif(std::str::from_utf8(s).ok()?)
    };
    let ifd0 = ifd(u32_at(4)? as usize);
    let mut found = None;
    if let Some(&(_, exif_off, _)) = ifd0.iter().find(|e| e.0 == 0x8769) {
        let exif = ifd(exif_off as usize);
        for tag in [0x9003u16, 0x9004] {
            if let Some(&(_, off, n)) = exif.iter().find(|e| e.0 == tag) {
                found = found.or_else(|| ascii(off, n));
            }
        }
    }
    found.or_else(|| ifd0.iter().find(|e| e.0 == 0x0132).and_then(|&(_, off, n)| ascii(off, n)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::scratch;

    /// A TIFF block with IFD0 -> Exif IFD -> DateTimeOriginal.
    pub fn tiff(le: bool, date: &str) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut t = Vec::new();
        t.extend_from_slice(if le { b"II" } else { b"MM" });
        t.extend_from_slice(&w16(42));
        t.extend_from_slice(&w32(8));
        // IFD0 at 8: one entry, the Exif IFD pointer.
        t.extend_from_slice(&w16(1));
        t.extend_from_slice(&w16(0x8769));
        t.extend_from_slice(&w16(4));
        t.extend_from_slice(&w32(1));
        t.extend_from_slice(&w32(26));
        t.extend_from_slice(&w32(0));
        // Exif IFD at 26: DateTimeOriginal, 20 ASCII bytes at 44.
        t.extend_from_slice(&w16(1));
        t.extend_from_slice(&w16(0x9003));
        t.extend_from_slice(&w16(2));
        t.extend_from_slice(&w32(20));
        t.extend_from_slice(&w32(44));
        t.extend_from_slice(&w32(0));
        assert_eq!(t.len(), 44);
        t.extend_from_slice(date.as_bytes());
        t.push(0);
        t
    }

    pub fn jpeg(date: &str) -> Vec<u8> {
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff(false, date));
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        j.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        j.extend_from_slice(&[0xFF, 0xE1]);
        j.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        j.extend(app1);
        j.extend_from_slice(&[0xFF, 0xDA, 0, 2, 0xFF, 0xD9]);
        j
    }

    fn bx(t: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(t);
        b.extend_from_slice(body);
        b
    }

    /// A HEIC shaped like an iPhone's: ftyp, meta (iinf with an Exif item, iloc), mdat.
    pub fn heic(date: &str) -> Vec<u8> {
        let mut exif = 6u32.to_be_bytes().to_vec();
        exif.extend_from_slice(b"Exif\0\0");
        exif.extend(tiff(true, date));
        let ftyp = bx(b"ftyp", b"heic\0\0\0\0mif1heic");
        let mut infe1 = vec![2, 0, 0, 0, 0, 1, 0, 0];
        infe1.extend_from_slice(b"hvc1");
        let mut infe2 = vec![2, 0, 0, 0, 0, 2, 0, 0];
        infe2.extend_from_slice(b"Exif");
        let mut iinf = vec![0, 0, 0, 0, 0, 2];
        iinf.extend(bx(b"infe", &infe1));
        iinf.extend(bx(b"infe", &infe2));
        let build = |exif_at: u32| {
            // iloc v1: offset 4 bytes, length 4 bytes, no base, no index.
            let mut iloc = vec![1, 0, 0, 0, 0x44, 0x00, 0, 2];
            for (id, off, len) in [(1u16, exif_at + exif.len() as u32, 4u32), (2, exif_at, exif.len() as u32)] {
                iloc.extend_from_slice(&id.to_be_bytes());
                iloc.extend_from_slice(&[0, 0, 0, 0, 0, 1]);
                iloc.extend_from_slice(&off.to_be_bytes());
                iloc.extend_from_slice(&len.to_be_bytes());
            }
            let mut meta = vec![0, 0, 0, 0];
            meta.extend(bx(b"hdlr", &[0u8; 24]));
            meta.extend(bx(b"iinf", &iinf));
            meta.extend(bx(b"iloc", &iloc));
            let mut f = ftyp.clone();
            f.extend(bx(b"meta", &meta));
            f
        };
        let head_len = build(0).len() as u32 + 8; // + mdat header
        let mut f = build(head_len);
        let mut mdat = exif.clone();
        mdat.extend_from_slice(b"HEVC");
        f.extend(bx(b"mdat", &mdat));
        f
    }

    #[test]
    fn reads_exif_dates() {
        let dir = scratch("exif");
        let j = dir.join("IMG_0001.JPG");
        std::fs::write(&j, jpeg("2026:12:05 19:32:10")).unwrap();
        assert_eq!(capture_date(&j).unwrap().to_string(), "2026-12-05T19:32:10");
        let h = dir.join("IMG_0002.HEIC");
        std::fs::write(&h, heic("2026:11:30 08:01:02")).unwrap();
        assert_eq!(capture_date(&h).unwrap().to_string(), "2026-11-30T08:01:02");
        let n = dir.join("none.jpg");
        std::fs::write(&n, [0xFF, 0xD8, 0xFF, 0xDA, 0, 2]).unwrap();
        assert!(capture_date(&n).is_none());
    }

    #[test]
    fn real_stills_dont_break_it() {
        // Test media from razor's library, when it's on this PC. A synthetic HEIC with no EXIF
        // item gives None; a phone JPEG may or may not carry a date, but must not panic.
        let lib = Path::new(r"F:\Space\Razor\TestMedia\Library\stills");
        for f in ["Photo 12MP.heic", "Photo EXIF Rotated.jpg"] {
            let p = lib.join(f);
            if p.exists() {
                let _ = capture_date(&p);
            }
        }
    }
}
