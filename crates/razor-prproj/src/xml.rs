//! A small read-only DOM over quick-xml. Premiere projects are gzip-compressed XML; the whole
//! document is held in one arena so element handles are just indices.

use anyhow::{Context, Result, bail};
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Default)]
struct Node {
    name: Box<str>,
    attrs: Vec<(Box<str>, Box<str>)>,
    text: String,
    children: Vec<u32>,
    parent: u32,
}

/// A parsed XML document. Node 0 is a synthetic root holding the document element.
#[derive(Debug)]
pub struct Doc {
    nodes: Vec<Node>,
}

/// Read a file that may be gzip-compressed (every .prproj since CS6) or plain text.
pub fn read_maybe_gzip(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("can't read {}", path.display()))?;
    decode_maybe_gzip(&bytes).with_context(|| format!("can't decode {}", path.display()))
}

pub fn decode_maybe_gzip(bytes: &[u8]) -> Result<String> {
    let raw = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::with_capacity(bytes.len() * 12);
        flate2::read::MultiGzDecoder::new(bytes).read_to_end(&mut out).context("gzip data is damaged")?;
        out
    } else {
        bytes.to_vec()
    };
    let raw = raw.strip_prefix(&[0xef, 0xbb, 0xbf][..]).map(|s| s.to_vec()).unwrap_or(raw);
    if raw.starts_with(&[0xff, 0xfe]) || raw.starts_with(&[0xfe, 0xff]) {
        return Ok(decode_utf16(&raw));
    }
    match String::from_utf8(raw) {
        Ok(s) => Ok(s),
        Err(e) => Ok(String::from_utf8_lossy(e.as_bytes()).into_owned()),
    }
}

fn decode_utf16(raw: &[u8]) -> String {
    let le = raw.starts_with(&[0xff, 0xfe]);
    let units: Vec<u16> = raw[2..]
        .chunks_exact(2)
        .map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
        .collect();
    String::from_utf16_lossy(&units)
}

fn resolve_ref(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let v = if let Some(h) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(h, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        return char::from_u32(v);
    }
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        _ => return None,
    })
}

/// Undo XML escaping in an attribute value or text run.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        match tail.find(';') {
            Some(j) if j <= 10 => {
                let name = &tail[..j];
                match resolve_ref(name) {
                    Some(c) => out.push(c),
                    None => {
                        out.push('&');
                        out.push_str(name);
                        out.push(';');
                    }
                }
                rest = &tail[j + 1..];
            }
            _ => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

fn push_element(nodes: &mut Vec<Node>, parent: u32, e: &BytesStart) -> u32 {
    let name: Box<str> = e.name().as_ref().into();
    let mut attrs = Vec::new();
    for a in e.attributes().with_checks(false).flatten() {
        attrs.push((Box::<str>::from(a.key.as_ref()), unescape(&a.value).into_boxed_str()));
    }
    let id = nodes.len() as u32;
    nodes.push(Node { name, attrs, text: String::new(), children: Vec::new(), parent });
    nodes[parent as usize].children.push(id);
    id
}

impl Doc {
    pub fn parse(text: &str) -> Result<Doc> {
        let mut nodes = vec![Node { name: "#root".into(), ..Default::default() }];
        let mut stack: Vec<u32> = vec![0];
        let mut reader = Reader::from_str(text);
        reader.config_mut().check_end_names = false;
        reader.config_mut().allow_dangling_amp = true;
        loop {
            let ev = reader.read_event().with_context(|| format!("XML error near byte {}", reader.buffer_position()))?;
            let top = *stack.last().unwrap();
            match ev {
                Event::Start(e) => {
                    let id = push_element(&mut nodes, top, &e);
                    stack.push(id);
                }
                Event::Empty(e) => {
                    push_element(&mut nodes, top, &e);
                }
                Event::End(_) => {
                    if stack.len() > 1 {
                        stack.pop();
                    }
                }
                Event::Text(t) => {
                    let raw = t.xml10_content();
                    let s = unescape(&raw);
                    nodes[top as usize].text.push_str(&s);
                }
                Event::CData(t) => {
                    nodes[top as usize].text.push_str(&t.into_inner());
                }
                Event::GeneralRef(r) => {
                    let n = &mut nodes[top as usize];
                    match resolve_ref(&r) {
                        Some(c) => n.text.push(c),
                        None => {
                            n.text.push('&');
                            n.text.push_str(&r);
                            n.text.push(';');
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if nodes[0].children.is_empty() {
            bail!("no XML in the file");
        }
        Ok(Doc { nodes })
    }

    /// The document element (`PremiereData` in a project).
    pub fn root(&self) -> El<'_> {
        El { doc: self, i: self.nodes[0].children[0] }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }
}

/// A handle to one element.
#[derive(Copy, Clone)]
pub struct El<'a> {
    doc: &'a Doc,
    i: u32,
}

impl std::fmt::Debug for El<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<{}", self.name())?;
        for (k, v) in &self.node().attrs {
            write!(f, " {k}=\"{v}\"")?;
        }
        write!(f, ">")
    }
}

impl PartialEq for El<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.i == o.i && std::ptr::eq(self.doc, o.doc)
    }
}

impl<'a> El<'a> {
    fn node(&self) -> &'a Node {
        &self.doc.nodes[self.i as usize]
    }
    pub fn index(&self) -> u32 {
        self.i
    }
    pub fn name(&self) -> &'a str {
        &self.node().name
    }
    pub fn attr(&self, k: &str) -> Option<&'a str> {
        self.node().attrs.iter().find(|(a, _)| &**a == k).map(|(_, v)| &**v)
    }
    pub fn attrs(&self) -> impl Iterator<Item = (&'a str, &'a str)> + 'a {
        self.node().attrs.iter().map(|(k, v)| (&**k, &**v))
    }
    /// Own text, trimmed.
    pub fn text(&self) -> &'a str {
        self.node().text.trim()
    }
    /// Own text exactly as written.
    pub fn raw_text(&self) -> &'a str {
        &self.node().text
    }
    pub fn parent(&self) -> Option<El<'a>> {
        let p = self.node().parent;
        (self.i != 0 && p != 0).then_some(El { doc: self.doc, i: p })
    }
    pub fn children(&self) -> impl Iterator<Item = El<'a>> + 'a {
        let doc = self.doc;
        self.node().children.iter().map(move |&i| El { doc, i })
    }
    pub fn has_children(&self) -> bool {
        !self.node().children.is_empty()
    }
    pub fn child(&self, name: &str) -> Option<El<'a>> {
        self.children().find(|c| c.name() == name)
    }
    pub fn children_named<'n>(&self, name: &'n str) -> impl Iterator<Item = El<'a>> + 'n
    where
        'a: 'n,
    {
        self.children().filter(move |c| c.name() == name)
    }
    /// Follow a slash-separated path of child names: `"ClipTrack/Track/ID"`.
    pub fn path(&self, p: &str) -> Option<El<'a>> {
        let mut cur = *self;
        for part in p.split('/').filter(|s| !s.is_empty()) {
            cur = cur.child(part)?;
        }
        Some(cur)
    }
    pub fn path_text(&self, p: &str) -> Option<&'a str> {
        self.path(p).map(|e| e.text())
    }
    pub fn child_text(&self, name: &str) -> Option<&'a str> {
        self.child(name).map(|e| e.text())
    }
    /// Every element below this one, depth first, in document order.
    pub fn descendants(&self) -> Vec<El<'a>> {
        let mut out = Vec::new();
        let mut stack: Vec<u32> = self.node().children.iter().rev().copied().collect();
        while let Some(i) = stack.pop() {
            out.push(El { doc: self.doc, i });
            stack.extend(self.doc.nodes[i as usize].children.iter().rev().copied());
        }
        out
    }
    /// First descendant with this name.
    pub fn find(&self, name: &str) -> Option<El<'a>> {
        let mut stack: Vec<u32> = self.node().children.iter().rev().copied().collect();
        while let Some(i) = stack.pop() {
            let n = &self.doc.nodes[i as usize];
            if &*n.name == name {
                return Some(El { doc: self.doc, i });
            }
            stack.extend(n.children.iter().rev().copied());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_and_empty_elements() {
        let d = Doc::parse(r#"<?xml version="1.0"?><A x="1"><B/><C>hi &amp; bye</C><B y="&quot;q&quot;">t</B></A>"#).unwrap();
        let a = d.root();
        assert_eq!(a.name(), "A");
        assert_eq!(a.attr("x"), Some("1"));
        let kids: Vec<_> = a.children().map(|c| c.name()).collect();
        assert_eq!(kids, ["B", "C", "B"]);
        assert_eq!(a.child_text("C"), Some("hi & bye"));
        assert_eq!(a.children_named("B").nth(1).unwrap().attr("y"), Some("\"q\""));
        assert_eq!(a.children_named("B").nth(1).unwrap().text(), "t");
        assert_eq!(a.children_named("B").next().unwrap().parent().unwrap().name(), "A");
    }

    #[test]
    fn gzip_and_plain_both_load() {
        use flate2::write::GzEncoder;
        use std::io::Write;
        let xml = "<R><S>1</S></R>";
        let mut enc = GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(xml.as_bytes()).unwrap();
        let gz = enc.finish().unwrap();
        assert_eq!(decode_maybe_gzip(&gz).unwrap(), xml);
        assert_eq!(decode_maybe_gzip(xml.as_bytes()).unwrap(), xml);
    }
}
