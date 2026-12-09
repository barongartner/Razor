//! A small XML toolkit: a writer that escapes properly and indents, and a DOM parser on top of
//! quick-xml for reading FCPXML and xmeml. Documents here are small (a few MB at most), so a
//! tree is simpler and fast enough.

use anyhow::{anyhow, bail, Result};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};

/// Escape text content.
pub fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c if is_xml_char(c) => out.push(c),
            _ => {}
        }
    }
}

/// Escape an attribute value (double-quoted). Newlines and tabs become character references so
/// attribute normalization doesn't turn them into spaces.
pub fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c if is_xml_char(c) => out.push(c),
            _ => {}
        }
    }
}

/// Characters XML 1.0 allows in a document.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// Builds an indented XML document. Elements close in the order they opened.
pub struct XmlWriter {
    buf: String,
    stack: Vec<String>,
    indent: &'static str,
}

impl XmlWriter {
    pub fn new() -> XmlWriter {
        XmlWriter { buf: String::with_capacity(64 * 1024), stack: Vec::new(), indent: "    " }
    }

    /// `<?xml ...?>` and an optional `<!DOCTYPE name>`.
    pub fn declaration(&mut self, doctype: Option<&str>) {
        self.buf.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        if let Some(d) = doctype {
            self.buf.push_str("<!DOCTYPE ");
            self.buf.push_str(d);
            self.buf.push_str(">\n");
        }
    }

    fn pad(&mut self) {
        for _ in 0..self.stack.len() {
            self.buf.push_str(self.indent);
        }
    }

    fn tag(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.pad();
        self.buf.push('<');
        self.buf.push_str(name);
        for (k, v) in attrs {
            self.buf.push(' ');
            self.buf.push_str(k);
            self.buf.push_str("=\"");
            escape_attr(v, &mut self.buf);
            self.buf.push('"');
        }
    }

    pub fn open(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.tag(name, attrs);
        self.buf.push_str(">\n");
        self.stack.push(name.to_string());
    }

    pub fn empty(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.tag(name, attrs);
        self.buf.push_str("/>\n");
    }

    /// `<name attrs>text</name>` on one line.
    pub fn leaf(&mut self, name: &str, attrs: &[(&str, &str)], text: &str) {
        self.tag(name, attrs);
        self.buf.push('>');
        escape_text(text, &mut self.buf);
        self.buf.push_str("</");
        self.buf.push_str(name);
        self.buf.push_str(">\n");
    }

    /// Element whose content is mixed (inline children), written on one line. `inner` is
    /// already-escaped markup.
    pub fn raw_leaf(&mut self, name: &str, attrs: &[(&str, &str)], inner: &str) {
        self.tag(name, attrs);
        self.buf.push('>');
        self.buf.push_str(inner);
        self.buf.push_str("</");
        self.buf.push_str(name);
        self.buf.push_str(">\n");
    }

    pub fn close(&mut self) {
        let name = self.stack.pop().expect("close without open");
        self.pad();
        self.buf.push_str("</");
        self.buf.push_str(&name);
        self.buf.push_str(">\n");
    }

    pub fn finish(mut self) -> String {
        while !self.stack.is_empty() {
            self.close();
        }
        self.buf
    }
}

impl Default for XmlWriter {
    fn default() -> Self {
        XmlWriter::new()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Elem(Element),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    /// Child elements in document order.
    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Elem(e) => Some(e),
            Node::Text(_) => None,
        })
    }
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.elements().filter(move |e| e.name == name)
    }
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.name == name)
    }
    /// Text of a direct child element, trimmed.
    pub fn child_text(&self, name: &str) -> Option<String> {
        self.child(name).map(|c| c.text().trim().to_string())
    }
    /// Walk a path of child names (`"rate/timebase"`).
    pub fn path(&self, path: &str) -> Option<&Element> {
        let mut e = self;
        for p in path.split('/') {
            e = e.child(p)?;
        }
        Some(e)
    }
    pub fn path_text(&self, path: &str) -> Option<String> {
        self.path(path).map(|c| c.text().trim().to_string())
    }
    /// All text inside this element, children included, in document order.
    pub fn text(&self) -> String {
        let mut s = String::new();
        self.collect_text(&mut s);
        s
    }
    fn collect_text(&self, out: &mut String) {
        for n in &self.children {
            match n {
                Node::Text(t) => out.push_str(t),
                Node::Elem(e) => e.collect_text(out),
            }
        }
    }
    /// Every descendant element (depth first) named `name`.
    pub fn descendants_named<'a>(&'a self, name: &'a str, out: &mut Vec<&'a Element>) {
        for e in self.elements() {
            if e.name == name {
                out.push(e);
            }
            e.descendants_named(name, out);
        }
    }
}

/// Parse a whole document into its root element. Fails on anything that isn't well-formed:
/// mismatched or unclosed tags, bad entities, several roots, or no root.
pub fn parse(text: &str) -> Result<Element> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = Reader::from_str(text);
    {
        let c = reader.config_mut();
        c.trim_text(false);
        c.check_end_names = true;
        c.expand_empty_elements = false;
    }
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;

    fn push_text(stack: &mut [Element], s: &str) -> Result<()> {
        match stack.last_mut() {
            Some(top) => {
                if let Some(Node::Text(t)) = top.children.last_mut() {
                    t.push_str(s);
                } else {
                    top.children.push(Node::Text(s.to_string()));
                }
                Ok(())
            }
            None => {
                if s.trim().is_empty() {
                    Ok(())
                } else {
                    bail!("text outside the root element")
                }
            }
        }
    }

    fn start(e: &quick_xml::events::BytesStart) -> Result<Element> {
        let name = e.name().as_ref().to_string();
        let mut attrs = Vec::new();
        for a in e.attributes() {
            let a = a.map_err(|err| anyhow!("bad attribute in <{name}>: {err}"))?;
            let k = a.key.as_ref().to_string();
            let v = a.normalized_value(XmlVersion::Implicit1_0).map_err(|err| anyhow!("bad attribute value in <{name}>: {err}"))?;
            attrs.push((k, v.into_owned()));
        }
        Ok(Element { name, attrs, children: Vec::new() })
    }

    fn finish_elem(stack: &mut Vec<Element>, root: &mut Option<Element>, el: Element) -> Result<()> {
        match stack.last_mut() {
            Some(parent) => parent.children.push(Node::Elem(el)),
            None => {
                if root.is_some() {
                    bail!("more than one root element");
                }
                *root = Some(el);
            }
        }
        Ok(())
    }

    loop {
        let ev = reader.read_event().map_err(|e| anyhow!("XML error: {e}"))?;
        match ev {
            Event::Start(e) => {
                if root.is_some() && stack.is_empty() {
                    bail!("more than one root element");
                }
                stack.push(start(&e)?);
            }
            Event::Empty(e) => {
                if root.is_some() && stack.is_empty() {
                    bail!("more than one root element");
                }
                let el = start(&e)?;
                finish_elem(&mut stack, &mut root, el)?;
            }
            Event::End(e) => {
                let el = stack.pop().ok_or_else(|| anyhow!("unexpected </{}>", e.name().as_ref()))?;
                if el.name != e.name().as_ref() {
                    bail!("</{}> closes <{}>", e.name().as_ref(), el.name);
                }
                finish_elem(&mut stack, &mut root, el)?;
            }
            Event::Text(t) => {
                let s = t.xml10_content();
                push_text(&mut stack, &s)?;
            }
            Event::CData(c) => {
                let s: &str = &c;
                push_text(&mut stack, s)?;
            }
            Event::GeneralRef(r) => {
                let s = match r.resolve_char_ref().map_err(|e| anyhow!("bad character reference: {e}"))? {
                    Some(ch) => ch.to_string(),
                    None => {
                        let name: &str = &r;
                        quick_xml::escape::resolve_predefined_entity(name)
                            .ok_or_else(|| anyhow!("unknown entity &{name};"))?
                            .to_string()
                    }
                };
                push_text(&mut stack, &s)?;
            }
            Event::Eof => break,
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) | Event::DocType(_) => {}
        }
    }
    if let Some(open) = stack.last() {
        bail!("<{}> is never closed", open.name);
    }
    root.ok_or_else(|| anyhow!("no root element"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_escapes_and_parses_back() {
        let mut w = XmlWriter::new();
        w.declaration(Some("fcpxml"));
        w.open("root", &[("a", "x \"y\" & <z>\nline")]);
        w.leaf("t", &[], "Tom & Jerry <3");
        w.empty("e", &[("k", "v")]);
        w.close();
        let s = w.finish();
        let r = parse(&s).unwrap();
        assert_eq!(r.name, "root");
        assert_eq!(r.attr("a"), Some("x \"y\" & <z>\nline"));
        assert_eq!(r.child_text("t").as_deref(), Some("Tom & Jerry <3"));
        assert_eq!(r.child("e").unwrap().attr("k"), Some("v"));
    }

    #[test]
    fn rejects_broken_documents() {
        assert!(parse("<a><b></a>").is_err());
        assert!(parse("<a>").is_err());
        assert!(parse("<a/><b/>").is_err());
        assert!(parse("<a>&bogus;</a>").is_err());
        assert!(parse("").is_err());
        assert!(parse("\u{feff}<a>&#65;&amp;<![CDATA[<x>]]></a>").unwrap().text() == "A&<x>");
    }
}
