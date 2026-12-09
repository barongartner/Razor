//! Tiny argument parser: positionals, `--name value`, `--name=value`, boolean `--flag`, and
//! `--` to end options. Each command declares which options take values and which are flags,
//! so a typo is an error instead of a silently ignored option.

use crate::error::{CliError, CliResult};

pub struct Spec {
    /// Options that take a value (`--adapter vulkan`). Repeatable ones keep every value.
    pub values: &'static [&'static str],
    pub flags: &'static [&'static str],
}

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub pos: Vec<String>,
    values: Vec<(String, String)>,
    flags: Vec<String>,
}

/// A positional that starts with `-` but is a number (`-0.5`), not an option.
fn is_number(s: &str) -> bool {
    s.len() > 1 && s.starts_with('-') && s[1..].parse::<f64>().is_ok()
}

pub fn parse(args: &[String], spec: &Spec) -> CliResult<Parsed> {
    let mut out = Parsed::default();
    let mut i = 0;
    let mut only_pos = false;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if only_pos || a == "-" || !a.starts_with('-') || is_number(a) {
            out.pos.push(a.clone());
            continue;
        }
        if a == "--" {
            only_pos = true;
            continue;
        }
        if !a.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option {a}")));
        }
        let body = &a[2..];
        let (name, inline) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (body, None),
        };
        if spec.values.contains(&name) {
            let v = match inline {
                Some(v) => v,
                None => {
                    let v = args.get(i).ok_or_else(|| CliError::Usage(format!("--{name} needs a value")))?;
                    i += 1;
                    v.clone()
                }
            };
            out.values.push((name.to_string(), v));
        } else if spec.flags.contains(&name) {
            if inline.is_some() {
                return Err(CliError::Usage(format!("--{name} doesn't take a value")));
            }
            out.flags.push(name.to_string());
        } else {
            return Err(CliError::Usage(format!("unknown option --{name}")));
        }
    }
    Ok(out)
}

impl Parsed {
    /// Last value given for `name`.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    /// Every value given for a repeatable option, in order.
    pub fn values(&self, name: &str) -> Vec<&str> {
        self.values.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect()
    }
    pub fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }
    /// Exactly `n` positionals, or a usage error showing `usage`.
    pub fn positionals(&self, n: usize, usage: &str) -> CliResult<&[String]> {
        if self.pos.len() != n {
            return Err(CliError::Usage(format!("usage: {usage}")));
        }
        Ok(&self.pos)
    }
    pub fn parse_value<T: std::str::FromStr>(&self, name: &str) -> CliResult<Option<T>> {
        match self.value(name) {
            None => Ok(None),
            Some(v) => v.parse().map(Some).map_err(|_| CliError::Usage(format!("bad value for --{name}: {v}"))),
        }
    }
}

/// `1920x1080` to (1920, 1080).
pub fn parse_size(s: &str) -> CliResult<(u32, u32)> {
    let bad = || CliError::Usage(format!("bad size {s} (want WIDTHxHEIGHT)"));
    let (w, h) = s.split_once(['x', 'X']).ok_or_else(bad)?;
    let (w, h): (u32, u32) = (w.trim().parse().map_err(|_| bad())?, h.trim().parse().map_err(|_| bad())?);
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return Err(bad());
    }
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: Spec = Spec { values: &["adapter", "remap", "size"], flags: &["json", "dry-run"] };

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn mixes_positionals_values_and_flags() {
        let p = parse(&v(&["a.razorproj", "--adapter", "gl", "1.5", "--json", "--remap=C:\\x=/y", "--remap", "D:\\=/d", "out.png"]), &SPEC).unwrap();
        assert_eq!(p.pos, v(&["a.razorproj", "1.5", "out.png"]));
        assert_eq!(p.value("adapter"), Some("gl"));
        assert_eq!(p.values("remap"), vec!["C:\\x=/y", "D:\\=/d"]);
        assert!(p.flag("json"));
        assert!(!p.flag("dry-run"));
        assert_eq!(p.positionals(3, "x").unwrap().len(), 3);
        assert!(p.positionals(2, "x").is_err());
    }

    #[test]
    fn errors() {
        assert_eq!(parse(&v(&["--nope"]), &SPEC), Err(CliError::Usage("unknown option --nope".into())));
        assert_eq!(parse(&v(&["--adapter"]), &SPEC), Err(CliError::Usage("--adapter needs a value".into())));
        assert_eq!(parse(&v(&["--json=1"]), &SPEC), Err(CliError::Usage("--json doesn't take a value".into())));
        assert_eq!(parse(&v(&["-x"]), &SPEC), Err(CliError::Usage("unknown option -x".into())));
    }

    #[test]
    fn negative_numbers_and_double_dash() {
        let p = parse(&v(&["-0.5", "--", "--json"]), &SPEC).unwrap();
        assert_eq!(p.pos, v(&["-0.5", "--json"]));
        assert!(!p.flag("json"));
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1920x1080").unwrap(), (1920, 1080));
        assert_eq!(parse_size("64X32").unwrap(), (64, 32));
        assert!(parse_size("0x5").is_err());
        assert!(parse_size("wide").is_err());
    }

    #[test]
    fn typed_values() {
        let p = parse(&v(&["--size", "3"]), &SPEC).unwrap();
        assert_eq!(p.parse_value::<u32>("size").unwrap(), Some(3));
        let p = parse(&v(&["--size", "x"]), &SPEC).unwrap();
        assert!(p.parse_value::<u32>("size").is_err());
        assert_eq!(p.parse_value::<u32>("adapter").unwrap(), None);
    }
}
