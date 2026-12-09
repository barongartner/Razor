//! Zero-shot shot-type tags (close-up / medium / wide, how many people) and the generic
//! "background" captions the visual score is calibrated against. All of it is just text prompts
//! run through the same CLIP text tower as search queries, so there is no extra model.

use crate::store::{PromptCache, dot, normalize};

/// One tag group: pick at most one label per frame.
pub struct TagGroup {
    pub name: &'static str,
    /// (label, prompts averaged into the label's vector)
    pub labels: &'static [(&'static str, &'static [&'static str])],
    /// Softmax probability the winning label needs.
    pub min_prob: f32,
}

pub const TAG_GROUPS: &[TagGroup] = &[
    TagGroup {
        name: "shot",
        labels: &[
            ("close_up", &["a close-up shot", "an extreme close-up photo", "a close-up photo of a face"]),
            ("medium", &["a medium shot of a person from the waist up", "a medium shot"]),
            ("wide", &["a wide shot", "a wide-angle photo of a large space", "a long shot of a scene far away"]),
        ],
        min_prob: 0.45,
    },
    TagGroup {
        name: "people",
        labels: &[
            ("no_people", &["a photo with no people in it", "an empty scene"]),
            ("one_person", &["a photo of one person", "a photo of a single person"]),
            ("two_people", &["a photo of two people"]),
            ("group", &["a photo of a small group of people"]),
            ("crowd", &["a photo of a large crowd of people", "a crowd in the stands"]),
        ],
        min_prob: 0.4,
    },
];

/// Generic captions that fit almost any frame. A frame only counts as a visual match when the
/// query fits it clearly better than these do, which makes scores comparable across queries
/// ("crowd" and "close-up of a phone" have very different raw cosines).
pub const BACKGROUND_PROMPTS: &[&str] = &["a photo", "a video frame", "an image", "a picture of something", "a screenshot"];

/// Every prompt the index needs embedded once per model.
pub fn all_prompts() -> Vec<&'static str> {
    let mut v: Vec<&str> = BACKGROUND_PROMPTS.to_vec();
    for g in TAG_GROUPS {
        for (_, ps) in g.labels {
            v.extend_from_slice(ps);
        }
    }
    v
}

/// Label vectors ready for classification (prompt vectors averaged and renormalized).
pub struct Tagger {
    groups: Vec<(f32, Vec<(&'static str, Vec<f32>)>)>,
    scale: f32,
}

impl Tagger {
    /// None when any prompt is missing from the cache.
    pub fn new(cache: &PromptCache, logit_scale: f32) -> Option<Tagger> {
        let mut groups = Vec::new();
        for g in TAG_GROUPS {
            let mut labels = Vec::new();
            for (label, ps) in g.labels {
                let mut acc: Vec<f32> = Vec::new();
                for p in *ps {
                    let v = cache.get(p)?;
                    if acc.is_empty() {
                        acc = vec![0.0; v.len()];
                    }
                    for (a, x) in acc.iter_mut().zip(v) {
                        *a += x;
                    }
                }
                normalize(&mut acc);
                labels.push((*label, acc));
            }
            groups.push((g.min_prob, labels));
        }
        Some(Tagger { groups, scale: if logit_scale > 0.0 { logit_scale } else { 100.0 } })
    }

    /// Tags for one frame embedding.
    pub fn tags(&self, v: &[f32]) -> Vec<String> {
        let mut out = Vec::new();
        for (min_prob, labels) in &self.groups {
            let logits: Vec<f32> = labels.iter().map(|(_, l)| self.scale * dot(v, l)).collect();
            let m = logits.iter().copied().fold(f32::MIN, f32::max);
            let sum: f32 = logits.iter().map(|x| (x - m).exp()).sum();
            let (bi, bl) = logits.iter().enumerate().fold((0, f32::MIN), |acc, (i, &x)| if x > acc.1 { (i, x) } else { acc });
            let p = (bl - m).exp() / sum;
            if p >= *min_prob {
                out.push(labels[bi].0.to_string());
            }
        }
        out
    }
}

/// Every tag label, for the UI's filter chips and the Ask AI tool schema.
pub fn all_labels() -> Vec<&'static str> {
    TAG_GROUPS.iter().flat_map(|g| g.labels.iter().map(|(l, _)| *l)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagger_picks_closest_label() {
        let mut c = PromptCache::default();
        // Give every prompt of a label the same axis; labels get distinct axes.
        let mut axis = 0;
        let dim = 16;
        for g in TAG_GROUPS {
            for (_, ps) in g.labels {
                for p in *ps {
                    let mut v = vec![0.0; dim];
                    v[axis] = 1.0;
                    c.insert(p, v);
                }
                axis += 1;
            }
        }
        let t = Tagger::new(&c, 100.0).unwrap();
        // Frame between "close_up" (axis 0) and "crowd" (axis 7).
        let mut f = vec![0.0; dim];
        f[0] = 0.7;
        f[7] = 0.7;
        normalize(&mut f);
        assert_eq!(t.tags(&f), vec!["close_up".to_string(), "crowd".to_string()]);
        // Ambiguous frame: no confident label.
        let mut f = vec![1.0; dim];
        normalize(&mut f);
        assert!(t.tags(&f).is_empty());
        assert!(Tagger::new(&PromptCache::default(), 100.0).is_none());
        assert_eq!(all_labels().len(), 8);
    }
}
