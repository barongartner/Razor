//! Text inside Premiere graphics and captions (`FormattedTextData`).
//!
//! The payload is a u64 byte count, the magic `44 33 22 11`, then a FlatBuffer: root table ->
//! document table. Document slot 0 is a vector of runs, slot 1 a vector of font names. A run
//! table holds its text (slot 0) and a style table (slot 1): font size override (slot 1, f32),
//! fill color (slot 2, a table of three ubyte channels), stroke color (slot 4), stroke on (slot
//! 5), stroke width (slot 6), tracking (slot 8). A run with no size override renders at 100.
//! Field layout follows the py-premiere project's reverse engineering (MIT), checked against
//! Premiere's own files.

pub const MAGIC: [u8; 4] = [0x44, 0x33, 0x22, 0x11];
const FB_START: usize = 12;
const DEFAULT_SIZE: f64 = 100.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextData {
    pub text: String,
    pub font: Option<String>,
    /// Points in the graphic's own space (Premiere's Font Size).
    pub size: f64,
    pub fill: Option<[u8; 3]>,
    pub stroke: Option<([u8; 3], f64)>,
    pub tracking: f64,
    /// 0 left, 1 right, 2 center (older payloads only).
    pub align: Option<u8>,
    /// Drop shadow: color, offset in pixels, angle in degrees, blur (older payloads only).
    pub shadow: Option<([u8; 3], f64, f64, f64)>,
}

/// Premiere 2018 to 2020 store a graphic's text as a u64 length and UTF-16 JSON:
/// `{"mTextParam":{"mAlignment":2,"mStyleSheet":{"mFontName":{"mParamValues":[[0,"Verdana"]]},
/// "mFontSize":..,"mFillColor":..,"mText":"Returning Home",...},...}}`. Colors are 0xRRGGBB.
fn decode_json(payload: &[u8]) -> Option<TextData> {
    let body = payload.get(8..)?;
    if body.len() < 4 || body[0] != b'{' || body[1] != 0 {
        return None;
    }
    let units: Vec<u16> = body.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let s = String::from_utf16_lossy(&units);
    let s = s.trim_end_matches('\0');
    let v: serde_json::Value = serde_json::from_str(s).ok()?;
    let tp = v.get("mTextParam")?;
    let ss = tp.get("mStyleSheet")?;
    // `{"mParamValues":[[0, value]]}`: the value at the first run.
    let pv = |k: &str| ss.get(k)?.get("mParamValues")?.as_array()?.first()?.as_array()?.get(1).cloned();
    let rgb = |c: u64| [((c >> 16) & 0xff) as u8, ((c >> 8) & 0xff) as u8, (c & 0xff) as u8];
    let text = ss.get("mText")?.as_str()?.to_string();
    let mut out = TextData { text, size: DEFAULT_SIZE, ..Default::default() };
    out.font = pv("mFontName").and_then(|f| f.as_str().map(str::to_string));
    if let Some(sz) = pv("mFontSize").and_then(|f| f.as_f64()).filter(|s| *s > 0.0) {
        out.size = sz;
    }
    if pv("mFillVisible").and_then(|f| f.as_bool()).unwrap_or(true) {
        out.fill = pv("mFillColor").and_then(|f| f.as_u64()).map(rgb);
    }
    if pv("mStrokeVisible").and_then(|f| f.as_bool()).unwrap_or(false) {
        let w = pv("mStrokeWidth").and_then(|f| f.as_f64()).unwrap_or(1.0);
        out.stroke = Some((pv("mStrokeColor").and_then(|f| f.as_u64()).map(rgb).unwrap_or([0, 0, 0]), w));
    }
    out.tracking = pv("mTracking").and_then(|f| f.as_f64()).unwrap_or(0.0);
    out.align = tp.get("mAlignment").and_then(|a| a.as_u64()).map(|a| a as u8);
    if tp.get("mShadowVisible").and_then(|b| b.as_bool()).unwrap_or(false) {
        let g = |k: &str| tp.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let col = tp.get("mShadowColor").and_then(|c| c.as_u64()).map(rgb).unwrap_or([0, 0, 0]);
        out.shadow = Some((col, g("mShadowOffset"), g("mShadowAngle"), g("mShadowBlur")));
    }
    out.text = out.text.replace("\r\n", "\n").replace('\r', "\n");
    Some(out)
}

struct Fb<'a>(&'a [u8]);

impl Fb<'_> {
    fn u8(&self, p: usize) -> Option<u8> {
        self.0.get(p).copied()
    }
    fn u16(&self, p: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.0.get(p..p + 2)?.try_into().ok()?))
    }
    fn u32(&self, p: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.0.get(p..p + 4)?.try_into().ok()?))
    }
    fn i32(&self, p: usize) -> Option<i32> {
        Some(i32::from_le_bytes(self.0.get(p..p + 4)?.try_into().ok()?))
    }
    fn f32(&self, p: usize) -> Option<f32> {
        Some(f32::from_le_bytes(self.0.get(p..p + 4)?.try_into().ok()?))
    }
    /// Follow an offset field at `p` (relative to itself).
    fn deref(&self, p: usize) -> Option<usize> {
        let t = p.checked_add(self.u32(p)? as usize)?;
        (t < self.0.len()).then_some(t)
    }
    /// Position of field `slot` of the table at `t`, if present.
    fn field(&self, t: usize, slot: usize) -> Option<usize> {
        if t % 4 != 0 {
            return None;
        }
        let vt = (t as i64) - self.i32(t)? as i64;
        if vt < 0 || vt % 2 != 0 {
            return None;
        }
        let vt = vt as usize;
        let vlen = self.u16(vt)? as usize;
        if vlen < 4 || vt + vlen > self.0.len() {
            return None;
        }
        let n = (vlen - 4) / 2;
        if slot >= n {
            return None;
        }
        let off = self.u16(vt + 4 + slot * 2)? as usize;
        (off != 0).then_some(t + off)
    }
    fn table(&self, t: usize, slot: usize) -> Option<usize> {
        self.deref(self.field(t, slot)?)
    }
    fn string_at(&self, s: usize) -> Option<String> {
        let len = self.u32(s)? as usize;
        let bytes = self.0.get(s + 4..s + 4 + len)?;
        String::from_utf8(bytes.to_vec()).ok()
    }
    fn vector(&self, v: usize) -> Vec<usize> {
        let Some(n) = self.u32(v) else { return Vec::new() };
        (0..n as usize).filter_map(|i| self.deref(v + 4 + i * 4)).collect()
    }
    fn color(&self, t: usize, slot: usize) -> Option<[u8; 3]> {
        let c = self.table(t, slot)?;
        let ch = |i: usize| self.field(c, i).and_then(|p| self.u8(p)).unwrap_or(0);
        Some([ch(0), ch(1), ch(2)])
    }
}

/// Decode a graphic's text payload (the FlatBuffer of Premiere 2021 and later, or the older
/// UTF-16 JSON). `None` when it's neither.
pub fn decode(payload: &[u8]) -> Option<TextData> {
    if let Some(t) = decode_json(payload) {
        return Some(t);
    }
    if payload.len() < FB_START + 4 || payload[8..12] != MAGIC {
        return None;
    }
    let fb = Fb(payload);
    let root = fb.deref(FB_START)?;
    let doc = fb.table(root, 0)?;
    let mut out = TextData { size: DEFAULT_SIZE, ..Default::default() };
    if let Some(fonts) = fb.field(doc, 1).and_then(|p| fb.deref(p)) {
        out.font = fb.vector(fonts).into_iter().filter_map(|s| fb.string_at(s)).find(|s| !s.is_empty());
    }
    let mut first_style = None;
    if let Some(runs) = fb.field(doc, 0).and_then(|p| fb.deref(p)) {
        for run in fb.vector(runs) {
            if let Some(s) = fb.table(run, 0).and_then(|s| fb.string_at(s)) {
                out.text.push_str(&s);
            }
            if first_style.is_none() {
                first_style = fb.table(run, 1);
            }
        }
    }
    if out.text.is_empty() {
        out.text = last_string(payload)?;
    }
    if let Some(st) = first_style {
        if let Some(sz) = fb.field(st, 1).and_then(|p| fb.f32(p)) {
            if sz.is_finite() && sz > 0.0 {
                out.size = sz as f64;
            }
        }
        out.fill = fb.color(st, 2);
        let stroke_on = fb.field(st, 5).and_then(|p| fb.u8(p)).unwrap_or(0) != 0;
        if stroke_on {
            let w = fb.field(st, 6).and_then(|p| fb.f32(p)).unwrap_or(0.0) as f64;
            out.stroke = Some((fb.color(st, 4).unwrap_or([0, 0, 0]), w));
        }
        out.tracking = fb.field(st, 8).and_then(|p| fb.f32(p)).unwrap_or(0.0) as f64;
    }
    // Premiere writes carriage returns between lines.
    out.text = out.text.replace("\r\n", "\n").replace('\r', "\n");
    Some(out)
}

/// The last length-prefixed, NUL-terminated UTF-8 string in the buffer: the text, in every
/// payload Premiere writes. Used when the table walk fails.
fn last_string(payload: &[u8]) -> Option<String> {
    let fb = Fb(payload);
    let mut best = None;
    let mut p = FB_START;
    while p + 4 <= payload.len() {
        if let Some(len) = fb.u32(p) {
            let len = len as usize;
            let end = p + 4 + len;
            if len > 0 && end < payload.len() && payload[end] == 0 {
                if let Ok(s) = std::str::from_utf8(&payload[p + 4..end]) {
                    if s.chars().all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')) {
                        best = Some(s.to_string());
                    }
                }
            }
        }
        p += 4;
    }
    best
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Build a minimal FormattedTextData payload: one run with `text`, one font, a size override
    /// and a fill color. Laid out by hand the way a FlatBuffer builder would.
    pub fn payload(text: &str, font: &str, size: f32, fill: [u8; 3]) -> Vec<u8> {
        let mut b: Vec<u8> = vec![0; 12];
        b[8..12].copy_from_slice(&MAGIC);
        let pad4 = |b: &mut Vec<u8>| {
            while b.len() % 4 != 0 {
                b.push(0)
            }
        };
        let put_u32 = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        // Root offset placeholder at 12.
        b.extend_from_slice(&[0; 4]);
        // vtables (2-aligned): each [vlen, objsize, slots...]
        let vt = |b: &mut Vec<u8>, slots: &[u16], objsize: u16| -> usize {
            pad4(b);
            let at = b.len();
            b.extend_from_slice(&((4 + slots.len() * 2) as u16).to_le_bytes());
            b.extend_from_slice(&objsize.to_le_bytes());
            for s in slots {
                b.extend_from_slice(&s.to_le_bytes());
            }
            at
        };
        let table = |b: &mut Vec<u8>, vtable: usize, fields: usize| -> usize {
            pad4(b);
            let at = b.len();
            b.extend_from_slice(&((at as i32) - (vtable as i32)).to_le_bytes());
            b.extend(std::iter::repeat(0u8).take(fields * 4));
            at
        };
        let string = |b: &mut Vec<u8>, s: &str| -> usize {
            pad4(b);
            let at = b.len();
            b.extend_from_slice(&(s.len() as u32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
            b.push(0);
            at
        };
        // Color table: three ubyte slots at offsets 4, 5, 6.
        let vt_color = vt(&mut b, &[4, 5, 6], 8);
        let color = table(&mut b, vt_color, 1);
        b[color + 4] = fill[0];
        b[color + 5] = fill[1];
        b[color + 6] = fill[2];
        // Style table: slot 1 size (f32 at +4), slot 2 color offset (at +8).
        let vt_style = vt(&mut b, &[0, 4, 8], 12);
        let style = table(&mut b, vt_style, 2);
        b[style + 4..style + 8].copy_from_slice(&size.to_le_bytes());
        put_u32(&mut b, style + 8, (color - (style + 8)) as u32);
        // Text string and run table: slot 0 text offset (+4), slot 1 style offset (+8).
        let s = string(&mut b, text);
        let vt_run = vt(&mut b, &[4, 8], 12);
        let run = table(&mut b, vt_run, 2);
        put_u32(&mut b, run + 4, (s - (run + 4)) as u32);
        put_u32(&mut b, run + 8, (style - (run + 8)) as u32);
        // Vectors.
        pad4(&mut b);
        let runs = b.len();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        put_u32(&mut b, runs + 4, (run - (runs + 4)) as u32);
        let f = string(&mut b, font);
        pad4(&mut b);
        let fonts = b.len();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        put_u32(&mut b, fonts + 4, (f - (fonts + 4)) as u32);
        // Document table: slot 0 runs, slot 1 fonts.
        let vt_doc = vt(&mut b, &[4, 8], 12);
        let doc = table(&mut b, vt_doc, 2);
        put_u32(&mut b, doc + 4, (runs - (doc + 4)) as u32);
        put_u32(&mut b, doc + 8, (fonts - (doc + 8)) as u32);
        // Root table: slot 0 document.
        let vt_root = vt(&mut b, &[4], 8);
        let root = table(&mut b, vt_root, 1);
        put_u32(&mut b, root + 4, (doc - (root + 4)) as u32);
        put_u32(&mut b, 12, (root - 12) as u32);
        let n = b.len() as u64;
        b[0..8].copy_from_slice(&n.to_le_bytes());
        b
    }

    #[test]
    fn decodes_text_font_size_and_fill() {
        let p = payload("Game Day\rSaturday", "SF Pro Display Bold", 72.0, [255, 200, 0]);
        let t = decode(&p).unwrap();
        assert_eq!(t.text, "Game Day\nSaturday");
        assert_eq!(t.font.as_deref(), Some("SF Pro Display Bold"));
        assert_eq!(t.size, 72.0);
        assert_eq!(t.fill, Some([255, 200, 0]));
    }

    #[test]
    fn decodes_the_older_json_payload() {
        let json = r#"{"mTextParam":{"mAlignment":2,"mShadowVisible":true,"mShadowColor":0,"mShadowOffset":10,"mShadowAngle":135,"mShadowBlur":4,"mStyleSheet":{"mFillColor":{"mParamValues":[[0,16744448]]},"mFillVisible":{"mParamValues":[[0,true]]},"mFontName":{"mParamValues":[[0,"Verdana"]]},"mFontSize":{"mParamValues":[[0,80]]},"mStrokeVisible":{"mParamValues":[[0,false]]},"mText":"Returning Home"}},"mVersion":1}"#;
        let units: Vec<u8> = json.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut p = (units.len() as u64).to_le_bytes().to_vec();
        p.extend(units);
        let t = decode(&p).unwrap();
        assert_eq!(t.text, "Returning Home");
        assert_eq!(t.font.as_deref(), Some("Verdana"));
        assert_eq!(t.size, 80.0);
        assert_eq!(t.fill, Some([255, 128, 0]));
        assert_eq!(t.align, Some(2));
        assert_eq!(t.shadow, Some(([0, 0, 0], 10.0, 135.0, 4.0)));
        assert_eq!(t.stroke, None);
    }

    #[test]
    fn not_text_is_none() {
        assert_eq!(decode(b"hello this is not a payload"), None);
    }
}
