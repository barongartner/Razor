//! The import report: what came across and everything that didn't, so the UI can show it.
//! Nothing is dropped without a line here.

use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Came across, but changed a little (a transition re-centered, a blend mode swapped).
    Info,
    /// Didn't come across, or came across in a way you'll see.
    Warning,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImportWarning {
    pub severity: Severity,
    /// Short stable code the UI can group by: `effect`, `transition`, `media_offline`, ...
    pub code: String,
    /// Where: `Sequence 1 / V2 / Clip 3.mp4`, or a bin path for media.
    pub context: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ImportCounts {
    pub media: usize,
    pub media_offline: usize,
    pub bins: usize,
    pub subclips: usize,
    pub sequences: usize,
    pub tracks: usize,
    pub items: usize,
    pub nested: usize,
    pub titles: usize,
    pub generators: usize,
    pub adjustment_layers: usize,
    pub transitions: usize,
    pub links: usize,
    pub markers: usize,
    pub keyframed_params: usize,
    pub speed_changes: usize,
    pub captions: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ImportReport {
    /// The .prproj that was read.
    pub source: String,
    /// `Project` object version (42 is Premiere Pro 2024).
    pub project_version: Option<u32>,
    pub counts: ImportCounts,
    pub warnings: Vec<ImportWarning>,
}

impl ImportReport {
    pub fn warn(&mut self, code: &str, context: impl Into<String>, message: impl Into<String>) {
        self.push(Severity::Warning, code, context, message);
    }
    pub fn info(&mut self, code: &str, context: impl Into<String>, message: impl Into<String>) {
        self.push(Severity::Info, code, context, message);
    }
    fn push(&mut self, severity: Severity, code: &str, context: impl Into<String>, message: impl Into<String>) {
        self.warnings.push(ImportWarning { severity, code: code.into(), context: context.into(), message: message.into() });
    }

    pub fn warning_count(&self) -> usize {
        self.warnings.iter().filter(|w| w.severity == Severity::Warning).count()
    }

    /// Identical messages folded together with a count and the first few places, warnings first.
    pub fn grouped(&self) -> Vec<(Severity, String, String, usize, Vec<String>)> {
        let mut map: BTreeMap<(Reverse<Severity>, String, String), (usize, Vec<String>)> = BTreeMap::new();
        for w in &self.warnings {
            let e = map.entry((Reverse(w.severity), w.code.clone(), w.message.clone())).or_default();
            e.0 += 1;
            if e.1.len() < 3 && !w.context.is_empty() && !e.1.contains(&w.context) {
                e.1.push(w.context.clone());
            }
        }
        map.into_iter().map(|((Reverse(sev), code, msg), (n, ctx))| (sev, code, msg, n, ctx)).collect()
    }

    /// Plain text for a dialog or a log.
    pub fn summary(&self) -> String {
        let c = &self.counts;
        let mut s = String::new();
        let _ = writeln!(s, "Opened {}", self.source);
        let _ = writeln!(
            s,
            "{} sequences, {} tracks, {} clips ({} nested, {} titles, {} generators, {} adjustment layers), {} transitions, {} links, {} markers, {} captions, {} keyframed settings, {} speed changes; {} media files ({} offline), {} subclips, {} bins.",
            c.sequences,
            c.tracks,
            c.items,
            c.nested,
            c.titles,
            c.generators,
            c.adjustment_layers,
            c.transitions,
            c.links,
            c.markers,
            c.captions,
            c.keyframed_params,
            c.speed_changes,
            c.media,
            c.media_offline,
            c.subclips,
            c.bins
        );
        let groups = self.grouped();
        if groups.is_empty() {
            let _ = writeln!(s, "Everything came across.");
        }
        for (sev, _code, msg, n, ctx) in groups {
            let tag = if sev == Severity::Warning { "Not imported" } else { "Changed" };
            let times = if n > 1 { format!(" ({n} times)") } else { String::new() };
            let at = if ctx.is_empty() { String::new() } else { format!(" [{}{}]", ctx.join("; "), if n > ctx.len() { "; ..." } else { "" }) };
            let _ = writeln!(s, "{tag}: {msg}{times}{at}");
        }
        s
    }
}
