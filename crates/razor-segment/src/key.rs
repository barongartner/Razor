//! Cache keys for matte folders.
//!
//! `m<media id>_<start ms>-<end ms>_<person|object>_<model hash>_r<refine hash>`, for example
//! `m12_20000-30000_person_3fa2b1c09d4e_r5d0c2a11`.
//!
//! - The model hash (12 hex) covers everything that changes the raw model output: the media
//!   file (path and size, since media ids repeat across projects that share a cache), source
//!   range, frame rate, rotation, processing size, model version and the object prompt.
//! - The refine hash (8 hex) covers the baked refinement, so re-refining only re-runs the cheap
//!   refine pass on the helper (the raw matte stays there under the model key).

use razor_core::{MatteKind, MattePrompt, MatteRefine, Rate};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Bump when the helper's model or its pre/post-processing changes, so old mattes re-run.
pub const MODEL_VERSION: &str = "rvm-mbv3-fp32.1+mobilesam-flow.1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatteKeys {
    /// Model output: names the helper's job folder (`~/jobs/razor-seg-<raw>`).
    pub raw: String,
    /// Refine hash alone: names the refined output inside the job folder (`out-<refine>`).
    pub refine: String,
    /// Final matte: names the local cache folder.
    pub full: String,
}

#[derive(Serialize)]
struct ModelInputs<'a> {
    v: &'a str,
    path: String,
    size: u64,
    kind: MatteKind,
    start: i64,
    end: i64,
    rate: (u32, u32),
    rotation: i32,
    max_size: u32,
    frame: Option<i64>,
    points: Vec<(f64, f64, bool)>,
    rect: Option<[f64; 4]>,
    stride: u32,
}

fn hex(bytes: &[u8], n: usize) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()[..n].to_string()
}

/// Paths compare the way Windows does: case-insensitive, either slash.
pub fn normalize_path(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

/// `object_stride`: object masks run SAM on every n-th frame and carry the mask with optical
/// flow in between (ignored for person mattes).
pub fn keys(media_path: &str, file_size: u64, prompt: &MattePrompt, refine: &MatteRefine, rate: Rate, rotation: i32, max_size: u32, object_stride: u32) -> MatteKeys {
    let object = prompt.kind == MatteKind::Object;
    let inputs = ModelInputs {
        v: MODEL_VERSION,
        path: normalize_path(media_path),
        size: file_size,
        kind: prompt.kind,
        start: prompt.source.start.0,
        end: prompt.source.end.0,
        rate: (rate.num, rate.den),
        rotation: rotation.rem_euclid(360),
        max_size,
        frame: object.then_some(prompt.frame.0),
        points: if object { prompt.points.iter().map(|p| (p.x, p.y, p.include)).collect() } else { Vec::new() },
        rect: if object { prompt.rect } else { None },
        stride: if object { object_stride.max(1) } else { 1 },
    };
    let model = Sha256::digest(serde_json::to_vec(&inputs).expect("serializes"));
    let kind = match prompt.kind {
        MatteKind::Person => "person",
        MatteKind::Object => "object",
    };
    let raw = format!(
        "m{}_{}-{}_{}_{}",
        prompt.media.0,
        prompt.source.start.millis(),
        prompt.source.end.millis(),
        kind,
        hex(&model, 12)
    );
    let r = Sha256::digest(serde_json::to_vec(refine).expect("serializes"));
    let refine = hex(&r, 8);
    let full = format!("{raw}_r{refine}");
    MatteKeys { raw, refine, full }
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{MattePoint, MediaId, Time, TimeRange};

    fn person() -> MattePrompt {
        MattePrompt::person(MediaId(12), TimeRange::new(Time::from_secs(20.0), Time::from_secs(30.0)))
    }

    #[test]
    fn keys_are_stable_and_readable() {
        let k = keys("C:\\Videos\\A.mp4", 1000, &person(), &MatteRefine::default(), Rate::FPS_30, 0, 1920, 2);
        assert!(k.raw.starts_with("m12_20000-30000_person_"), "{}", k.raw);
        assert_eq!(k.raw.len(), "m12_20000-30000_person_".len() + 12);
        assert_eq!(k.full, format!("{}_r{}", k.raw, k.refine));
        assert!(k.full.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        // Same inputs, same key; the path's case and slashes don't matter.
        let again = keys("c:/videos/a.mp4", 1000, &person(), &MatteRefine::default(), Rate::FPS_30, 0, 1920, 2);
        assert_eq!(k, again);
    }

    #[test]
    fn what_changes_which_key() {
        let base = keys("a.mp4", 1000, &person(), &MatteRefine::default(), Rate::FPS_30, 0, 1920, 2);
        // Refine changes only the refine part.
        let r = keys("a.mp4", 1000, &person(), &MatteRefine { feather: 2.0, ..MatteRefine::default() }, Rate::FPS_30, 0, 1920, 2);
        assert_eq!(r.raw, base.raw);
        assert_ne!(r.full, base.full);
        // Another file of the same name, or a re-export, changes the model key.
        assert_ne!(keys("a.mp4", 1001, &person(), &MatteRefine::default(), Rate::FPS_30, 0, 1920, 2).raw, base.raw);
        assert_ne!(keys("a.mp4", 1000, &person(), &MatteRefine::default(), Rate::FPS_30, 90, 1920, 2).raw, base.raw);
        // Object clicks change it; for person mattes the frame field is ignored.
        let mut p2 = person();
        p2.frame = Time::from_secs(25.0);
        assert_eq!(keys("a.mp4", 1000, &p2, &MatteRefine::default(), Rate::FPS_30, 0, 1920, 2).raw, base.raw);
        let range = person().source;
        let click = |x| MattePoint { x, y: 0.5, include: true };
        let o1 = MattePrompt::object(MediaId(12), range, Time::from_secs(21.0), vec![click(0.4)], None);
        let o2 = MattePrompt::object(MediaId(12), range, Time::from_secs(21.0), vec![click(0.6)], None);
        let k1 = keys("a.mp4", 1000, &o1, &MatteRefine::default(), Rate::FPS_30, 0, 1920, 2);
        assert!(k1.raw.contains("_object_"));
        // The SAM stride changes an object matte, but not a person matte.
        assert_ne!(k1.raw, keys("a.mp4", 1000, &o1, &MatteRefine::default(), Rate::FPS_30, 0, 1920, 3).raw);
        assert_eq!(base.raw, keys("a.mp4", 1000, &person(), &MatteRefine::default(), Rate::FPS_30, 0, 1920, 3).raw);
        assert_ne!(k1.raw, keys("a.mp4", 1000, &o2, &MatteRefine::default(), Rate::FPS_30, 0, 1920, 2).raw);
    }
}
