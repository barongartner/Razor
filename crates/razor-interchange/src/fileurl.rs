//! File paths and `file://` URLs. Razor keeps absolute Windows paths; FCPXML, OTIO and xmeml
//! want URLs. Spaces, non-ASCII names and drive letters all have to survive the trip.

/// `C:\Users\Baron\Videos\clip 1.mp4` to `file:///C:/Users/Baron/Videos/clip%201.mp4`.
/// UNC paths (`\\server\share\x`) become `file://server/share/x`; Unix paths `file:///x/y`.
/// Relative paths are encoded without a scheme.
pub fn path_to_url(path: &str) -> String {
    let p = path.replace('\\', "/");
    if let Some(unc) = p.strip_prefix("//") {
        let (host, rest) = unc.split_once('/').unwrap_or((unc, ""));
        return format!("file://{}/{}", encode(host), encode(rest));
    }
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let rest = &p[2..];
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        return format!("file:///{}:/{}", &p[..1].to_ascii_uppercase(), encode(rest));
    }
    if p.starts_with('/') {
        return format!("file://{}", encode(&p));
    }
    encode(&p)
}

/// Same as `path_to_url` but in the `file://localhost/C:/...` form Final Cut Pro 7 and
/// Premiere write in xmeml.
pub fn path_to_localhost_url(path: &str) -> String {
    let u = path_to_url(path);
    match u.strip_prefix("file:///") {
        Some(rest) => format!("file://localhost/{rest}"),
        None => u,
    }
}

/// Percent-encode everything except unreserved characters and `/`.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decode `%XX` escapes (UTF-8). Broken escapes are kept as written.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// A `file:` URL (or a bare path) back to a native path. Windows drive and UNC paths come back
/// with backslashes; Mac and Linux paths stay as they are. Returns None for other schemes
/// (http and so on).
pub fn url_to_path(url: &str) -> Option<String> {
    let u = url.trim();
    let lower = u.to_ascii_lowercase();
    if !lower.starts_with("file:") {
        if lower.contains("://") {
            return None;
        }
        // Already a path.
        return Some(native(&percent_decode_if_url_like(u)));
    }
    let rest = &u[5..];
    let rest = if let Some(r) = rest.strip_prefix("//") {
        // Authority: empty, localhost, or a server name (UNC).
        let (host, path) = match r.find('/') {
            Some(i) => (&r[..i], &r[i..]),
            None => (r, ""),
        };
        let host_l = host.to_ascii_lowercase();
        if host.is_empty() || host_l == "localhost" {
            path.to_string()
        } else if host.len() == 2 && host.as_bytes()[1] == b':' {
            // file://C:/x (malformed but common)
            format!("/{host}{path}")
        } else {
            return Some(format!("\\\\{}{}", percent_decode(host), percent_decode(path).replace('/', "\\")));
        }
    } else {
        rest.to_string()
    };
    let decoded = percent_decode(&rest);
    Some(native(&decoded))
}

fn percent_decode_if_url_like(s: &str) -> String {
    if s.contains('%') { percent_decode(s) } else { s.to_string() }
}

/// `/C:/x/y` or `C:/x/y` to `C:\x\y`; other paths untouched.
fn native(p: &str) -> String {
    let s = p.strip_prefix('/').filter(|r| is_drive(r)).unwrap_or(p);
    if is_drive(s) { s.replace('/', "\\") } else { s.to_string() }
}

fn is_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'/' || b[2] == b'\\')
}

/// Key for comparing paths: case-insensitive with one kind of slash (Windows rules).
pub fn path_key(p: &str) -> String {
    p.replace('/', "\\").to_lowercase()
}

/// File name without the folders (`C:\a\b.mp4` gives `b.mp4`). Handles both slash kinds.
pub fn file_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// File name without extension.
pub fn file_stem(p: &str) -> &str {
    let n = file_name(p);
    match n.rfind('.') {
        Some(i) if i > 0 => &n[..i],
        _ => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_round_trip() {
        let cases = [
            r"C:\Users\Baron\Videos\Capital Building 1.mp4",
            r"F:\Space\Razor\TestMedia\interchange\100% #1 & co (final).mov",
            r"C:\Users\Baron\Documents\McKnight Mustangs\Héllo wörld.MOV",
            r"\\nas\media\clip a.mxf",
        ];
        for c in cases {
            let u = path_to_url(c);
            assert!(!u.contains(' '), "{u}");
            assert_eq!(url_to_path(&u).unwrap(), c, "{u}");
            assert_eq!(url_to_path(&path_to_localhost_url(c)).unwrap(), c);
        }
        assert_eq!(path_to_url(r"C:\a b\c.mp4"), "file:///C:/a%20b/c.mp4");
    }

    #[test]
    fn foreign_url_forms() {
        assert_eq!(url_to_path("file://localhost/C%3a/Users/x%20y.mov").unwrap(), r"C:\Users\x y.mov");
        assert_eq!(url_to_path("file:///Volumes/Media/My%20Movie.mov").unwrap(), "/Volumes/Media/My Movie.mov");
        assert_eq!(url_to_path("file://C:/x/y.mov").unwrap(), r"C:\x\y.mov");
        assert_eq!(url_to_path("file:/C:/x/y.mov").unwrap(), r"C:\x\y.mov");
        assert_eq!(url_to_path(r"D:\raw\a.mov").unwrap(), r"D:\raw\a.mov");
        assert!(url_to_path("https://example.com/a.mov").is_none());
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%2"), "a%2");
    }

    #[test]
    fn names() {
        assert_eq!(file_name(r"C:\a\b c.mp4"), "b c.mp4");
        assert_eq!(file_stem("/x/y/IMG_1234.MOV"), "IMG_1234");
        assert_eq!(file_stem(".hidden"), ".hidden");
    }
}
