//! Bring a whole project into this one (File > Import > Premiere Pro Project "into the current
//! project"). The other project has to be built with ids that start past this project's id
//! counter (`Project::start_ids_at(self.ids().peek())` before building it), so nothing needs
//! renumbering: its media, bins, sequences, multicams and subclips move across as they are, and
//! its top-level bins go under one new bin named after it.

use super::common::*;
use crate::ids::*;
use crate::project::Project;
use crate::EditResult;

/// What `absorb_project` brought in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Absorbed {
    /// The new bin everything was filed under.
    pub bin: Option<BinId>,
    pub media: Vec<MediaId>,
    pub sequences: Vec<SequenceId>,
}

impl Project {
    /// Never hand out an id below `v` again. Use it on a fresh project before building it with
    /// ids that must not collide with another project's (see `absorb_project`).
    pub fn start_ids_at(&self, v: u64) {
        self.next_id.bump_to(v);
    }

    /// Move everything in `other` into this project. `bin_name` names the bin its media and
    /// bins go under (empty: straight into the root). Fails, changing nothing, when an id of
    /// `other` collides with one here.
    pub fn absorb_project(&mut self, other: Project, bin_name: &str) -> EditResult<Absorbed> {
        let mut merged = self.clone();
        merged.next_id.bump_to(other.ids().peek().max(self.ids().peek()));
        let top: Option<BinId> = if bin_name.trim().is_empty() {
            None
        } else {
            let id: BinId = merged.alloc();
            merged.bins.push(crate::media::Bin { id, name: unique_bin_name(&merged, bin_name.trim()), parent: None });
            Some(id)
        };
        let out = Absorbed { bin: top, media: other.media.iter().map(|m| m.id).collect(), sequences: other.sequences.iter().map(|s| s.id).collect() };
        for mut b in other.bins {
            if b.parent.is_none() {
                b.parent = top;
            }
            merged.bins.push(b);
        }
        merged.smart_bins.extend(other.smart_bins);
        for mut m in other.media {
            if m.bin.is_none() {
                m.bin = top;
            }
            merged.media.push(m);
        }
        for mut s in other.subclips {
            if s.bin.is_none() {
                s.bin = top;
            }
            merged.subclips.push(s);
        }
        merged.sequences.extend(other.sequences);
        merged.multicams.extend(other.multicams);
        for (name, style) in other.title_styles {
            if !merged.title_styles.iter().any(|(n, _)| *n == name) {
                merged.title_styles.push((name, style));
            }
        }
        for t in other.templates {
            if !merged.templates.iter().any(|x| x.id == t.id) {
                merged.templates.push(t);
            }
        }
        for (k, v) in other.settings.media_color {
            merged.settings.media_color.entry(k).or_insert(v);
        }
        if let Err(errs) = merged.validate() {
            return Err(invalid(format!("can't merge the projects: {}", errs.into_iter().take(3).collect::<Vec<_>>().join("; "))));
        }
        *self = merged;
        Ok(out)
    }
}

fn unique_bin_name(p: &Project, want: &str) -> String {
    let taken = |n: &str| p.bins.iter().any(|b| b.parent.is_none() && b.name == n);
    if !taken(want) {
        return want.to_string();
    }
    (2..).map(|i| format!("{want} {i}")).find(|n| !taken(n)).unwrap_or_else(|| want.to_string())
}

#[cfg(test)]
mod tests {
    use crate::*;

    fn with_media(p: &mut Project, name: &str) -> MediaId {
        crate::testutil::add_media(p, name, 5.0, true, 1)
    }

    #[test]
    fn absorb_moves_everything_under_one_bin() {
        let mut a = Project::new("A");
        with_media(&mut a, "a1");
        // Built the way razor-prproj builds an import: ids start past `a`'s, sequences made after.
        let mut b = Project::new("B");
        b.sequences.clear();
        b.active_sequence = None;
        b.start_ids_at(a.ids().peek());
        let st = b.settings.default_sequence.clone();
        b.add_sequence("Premiere Seq", st);
        let bin = b.add_bin("Footage", None).unwrap();
        let m = with_media(&mut b, "b1");
        b.move_to_bin(&[m], Some(bin)).unwrap();
        let m2 = with_media(&mut b, "b2");
        let seqs_before = a.sequences.len();
        let r = a.absorb_project(b, "Premiere: B").unwrap();
        assert_eq!(a.media.len(), 3);
        assert_eq!(a.sequences.len(), seqs_before + 1);
        let top = r.bin.unwrap();
        assert_eq!(a.media(m2).unwrap().bin, Some(top));
        assert_eq!(a.media(m).unwrap().bin, Some(bin));
        assert_eq!(a.bins.iter().find(|x| x.id == bin).unwrap().parent, Some(top));
        a.validate().unwrap();
        // New ids never collide with what came in.
        let fresh: u64 = a.alloc::<MediaId>().0;
        assert!(fresh > m2.0);
    }

    #[test]
    fn absorb_refuses_colliding_ids() {
        let mut a = Project::new("A");
        with_media(&mut a, "a1");
        let mut b = Project::new("B");
        with_media(&mut b, "b1");
        let before = a.clone();
        assert!(a.absorb_project(b, "B").is_err());
        assert_eq!(a.media.len(), before.media.len());
    }
}
