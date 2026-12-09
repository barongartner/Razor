//! Audio roles and subroles (Final Cut roles): dialogue, music, effects or a custom role, each
//! with optional subroles ("Dialogue" / "Interview"). A role sits on an audio track and every
//! item on it shares it, unless the item sets its own. Items with neither are dialogue, as in
//! Final Cut.
//!
//! Custom roles and every subrole are declared in `Project::audio_roles` (setting a role
//! declares it), so the UI can list and color them and a typo can't make a new stem.
//!
//! `stem_plan` describes the stems an export makes: one per role (or per subrole), each with
//! the items it holds. razor-export renders each stem as the sequence mix with only those items
//! audible (track faders, pans, track effects and the master bus still apply).

use super::common::*;
use crate::ids::*;
use crate::media::Label;
use crate::project::Project;
use crate::sequence::*;
use crate::time::Time;
use crate::validate::Check;
use crate::EditResult;
use serde::{Deserialize, Serialize};

/// The role itself. Serialized tagged (`{"type":"effects"}`, `{"type":"custom","name":"Foley"}`);
/// a plain id string also loads (`"dialogue"`, `"sfx"`: media tags written before roles were
/// unified), and a custom role spelled like a built-in one loads as the built-in.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RoleKind {
    Dialogue,
    Music,
    /// Sound effects ("sfx" in audio tagging).
    Effects,
    /// Room tone, wind, traffic beds.
    Ambience,
    Custom { name: String },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TaggedKind {
    Dialogue,
    Music,
    #[serde(alias = "sfx")]
    Effects,
    #[serde(alias = "ambient")]
    Ambience,
    Custom { name: String },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum KindRepr {
    Id(String),
    Tagged(TaggedKind),
}

impl<'de> Deserialize<'de> for RoleKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match KindRepr::deserialize(d)? {
            KindRepr::Id(s) => RoleKind::from_name(&s),
            KindRepr::Tagged(TaggedKind::Dialogue) => RoleKind::Dialogue,
            KindRepr::Tagged(TaggedKind::Music) => RoleKind::Music,
            KindRepr::Tagged(TaggedKind::Effects) => RoleKind::Effects,
            KindRepr::Tagged(TaggedKind::Ambience) => RoleKind::Ambience,
            KindRepr::Tagged(TaggedKind::Custom { name }) => RoleKind::from_name(&name),
        })
    }
}

impl RoleKind {
    /// The built-in roles, in stem order.
    pub const BUILTIN: [RoleKind; 4] = [RoleKind::Dialogue, RoleKind::Music, RoleKind::Effects, RoleKind::Ambience];

    pub fn name(&self) -> &str {
        match self {
            RoleKind::Dialogue => "Dialogue",
            RoleKind::Music => "Music",
            RoleKind::Effects => "Effects",
            RoleKind::Ambience => "Ambience",
            RoleKind::Custom { name } => name,
        }
    }
    /// Id used in tools and file names: `dialogue`, `music`, `effects`, `ambience`, or the
    /// custom name in lower case.
    pub fn id(&self) -> String {
        self.name().to_lowercase()
    }
    /// A role from its name: the built-in ones by name or id (any case, "sfx" and "sound
    /// effects" are effects), anything else custom.
    pub fn from_name(name: &str) -> RoleKind {
        match name.trim().to_lowercase().as_str() {
            "dialogue" => RoleKind::Dialogue,
            "music" => RoleKind::Music,
            "effects" | "sfx" | "sound effects" => RoleKind::Effects,
            "ambience" | "ambient" => RoleKind::Ambience,
            _ => RoleKind::Custom { name: name.trim().to_string() },
        }
    }
    pub fn is_custom(&self) -> bool {
        matches!(self, RoleKind::Custom { .. })
    }
    fn order(&self) -> (u8, String) {
        match self {
            RoleKind::Dialogue => (0, String::new()),
            RoleKind::Music => (1, String::new()),
            RoleKind::Effects => (2, String::new()),
            RoleKind::Ambience => (3, String::new()),
            RoleKind::Custom { name } => (4, name.to_lowercase()),
        }
    }
    /// Same role, custom names compared without case.
    pub fn same(&self, o: &RoleKind) -> bool {
        match (self, o) {
            (RoleKind::Custom { name: a }, RoleKind::Custom { name: b }) => a.eq_ignore_ascii_case(b),
            _ => self == o,
        }
    }
}

/// The one audio role type: a role with an optional subrole. Used on tracks and items
/// (`Track::role`, `Sequence::item_roles`), on media from audio tagging (`MediaItem::audio_role`),
/// by smart bins (`SmartRule::AudioRole`) and for export stems.
///
/// Serialized as `{"role":{"type":"music"},"subrole":"Score"}`. A bare id string also loads
/// (`"music"`, `"sfx"`), which is how media tags and smart bins were written before.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct AudioRole {
    pub role: RoleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
}

#[derive(Deserialize)]
struct RoleStruct {
    role: RoleKind,
    #[serde(default)]
    subrole: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RoleRepr {
    Id(String),
    Full(RoleStruct),
}

impl<'de> Deserialize<'de> for AudioRole {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match RoleRepr::deserialize(d)? {
            RoleRepr::Id(s) => AudioRole::new(RoleKind::from_name(&s)),
            RoleRepr::Full(r) => AudioRole { role: r.role, subrole: r.subrole },
        })
    }
}

impl From<RoleKind> for AudioRole {
    fn from(role: RoleKind) -> AudioRole {
        AudioRole::new(role)
    }
}

impl AudioRole {
    pub fn new(role: RoleKind) -> AudioRole {
        AudioRole { role, subrole: None }
    }
    pub fn dialogue() -> AudioRole {
        AudioRole::new(RoleKind::Dialogue)
    }
    pub fn music() -> AudioRole {
        AudioRole::new(RoleKind::Music)
    }
    pub fn effects() -> AudioRole {
        AudioRole::new(RoleKind::Effects)
    }
    pub fn ambience() -> AudioRole {
        AudioRole::new(RoleKind::Ambience)
    }
    pub fn custom(name: &str) -> AudioRole {
        AudioRole::new(RoleKind::Custom { name: name.trim().to_string() })
    }
    /// A role from an id or label: `dialogue`, `sfx`, `Music: Score`, `Foley`.
    pub fn from_id(s: &str) -> AudioRole {
        match s.split_once(':') {
            Some((r, sub)) if !sub.trim().is_empty() => AudioRole::new(RoleKind::from_name(r)).sub(sub),
            _ => AudioRole::new(RoleKind::from_name(s.trim_end_matches(':'))),
        }
    }
    pub fn sub(mut self, subrole: &str) -> AudioRole {
        self.subrole = Some(subrole.trim().to_string());
        self
    }
    /// "Dialogue" or "Dialogue: Interview".
    pub fn label(&self) -> String {
        match &self.subrole {
            Some(s) => format!("{}: {s}", self.role.name()),
            None => self.role.name().to_string(),
        }
    }
    /// Same role and subrole, names compared without case.
    pub fn same(&self, o: &AudioRole) -> bool {
        self.role.same(&o.role)
            && match (&self.subrole, &o.subrole) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                (None, None) => true,
                _ => false,
            }
    }
    /// Whether `other` falls under this role as a filter: same role, and same subrole when
    /// this one names a subrole (a plain role matches all its subroles).
    pub fn matches(&self, other: &AudioRole) -> bool {
        if self.subrole.is_some() { self.same(other) } else { self.role.same(&other.role) }
    }
}

/// A role set on one item (overrides its track's role).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemRole {
    pub item: ItemId,
    pub role: AudioRole,
}

/// A declared role: a custom role, or a built-in one that has subroles or a color.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoleDef {
    pub role: RoleKind,
    #[serde(default)]
    pub subroles: Vec<String>,
    #[serde(default)]
    pub color: Label,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StemSplit {
    /// One stem per role; subroles fold into their role.
    #[default]
    Roles,
    /// One stem per subrole (items with only a role get the role's own stem).
    Subroles,
}

/// One stem file of an export.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stem {
    /// "Dialogue" or "Dialogue: Interview".
    pub name: String,
    /// For the file name: "dialogue", "dialogue-interview".
    pub file_suffix: String,
    pub role: RoleKind,
    pub subrole: Option<String>,
    /// Items audible in this stem.
    pub items: Vec<ItemId>,
    /// Tracks holding those items.
    pub tracks: Vec<TrackId>,
}

/// What an export by roles makes. Every audible item of the sequence is in exactly one stem.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StemPlan {
    pub sequence: SequenceId,
    pub duration: Time,
    pub split: StemSplit,
    pub stems: Vec<Stem>,
}

fn file_part(s: &str) -> String {
    let mut out = String::new();
    for ch in s.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

impl Sequence {
    /// The role an item plays: its own, else its track's, else dialogue. None for items that
    /// aren't on an audio track.
    pub fn effective_role(&self, item: ItemId) -> Option<AudioRole> {
        let t = self.track_of(item)?;
        if t.kind != TrackKind::Audio {
            return None;
        }
        let own = self.item_roles.iter().find(|r| r.item == item).map(|r| r.role.clone());
        Some(own.or_else(|| t.role.clone()).unwrap_or_else(AudioRole::dialogue))
    }
}

impl Project {
    fn role_def_mut(&mut self, role: &RoleKind) -> Option<&mut RoleDef> {
        self.audio_roles.iter_mut().find(|d| d.role.same(role))
    }

    /// Declare a role (and subrole). Built-in roles exist already; declaring one only matters
    /// for its subroles and color. Uses the spelling already declared for a name.
    pub fn define_audio_role(&mut self, role: &AudioRole) -> EditResult<AudioRole> {
        if role.role.name().trim().is_empty() {
            return Err(invalid("a role needs a name"));
        }
        if let RoleKind::Custom { name } = &role.role {
            if !matches!(RoleKind::from_name(name), RoleKind::Custom { .. }) {
                return Err(invalid(format!("{name} is a built-in role")));
            }
        }
        if role.subrole.as_deref().map(|s| s.trim().is_empty()).unwrap_or(false) {
            return Err(invalid("a subrole needs a name"));
        }
        if self.role_def_mut(&role.role).is_none() && (matches!(role.role, RoleKind::Custom { .. }) || role.subrole.is_some()) {
            self.audio_roles.push(RoleDef { role: role.role.clone(), subroles: Vec::new(), color: Label::None });
        }
        let mut out = role.clone();
        if let Some(d) = self.role_def_mut(&role.role) {
            out.role = d.role.clone();
            if let Some(sub) = &role.subrole {
                match d.subroles.iter().find(|s| s.eq_ignore_ascii_case(sub)) {
                    Some(s) => out.subrole = Some(s.clone()),
                    None => d.subroles.push(sub.trim().to_string()),
                }
            }
        }
        Ok(out)
    }

    pub fn set_audio_role_color(&mut self, role: &RoleKind, color: Label) -> EditResult<()> {
        self.define_audio_role(&AudioRole::new(role.clone()))?;
        if self.role_def_mut(role).is_none() {
            self.audio_roles.push(RoleDef { role: role.clone(), subroles: Vec::new(), color });
        }
        self.role_def_mut(role).unwrap().color = color;
        Ok(())
    }

    /// Every role and subrole the project knows: built-ins, then custom ones by name.
    pub fn audio_role_list(&self) -> Vec<AudioRole> {
        let mut kinds = RoleKind::BUILTIN.to_vec();
        let mut custom: Vec<RoleKind> = self.audio_roles.iter().map(|d| d.role.clone()).filter(|r| matches!(r, RoleKind::Custom { .. })).collect();
        custom.sort_by_key(|r| r.order());
        kinds.extend(custom);
        let mut out = Vec::new();
        for k in kinds {
            out.push(AudioRole::new(k.clone()));
            if let Some(d) = self.audio_roles.iter().find(|d| d.role.same(&k)) {
                for s in &d.subroles {
                    out.push(AudioRole::new(k.clone()).sub(s));
                }
            }
        }
        out
    }

    /// Remove a custom role or a subrole. Tracks and items using it lose it (a removed subrole
    /// leaves them on the plain role). Built-in roles can only lose subroles.
    pub fn remove_audio_role(&mut self, role: &AudioRole) -> EditResult<()> {
        match &role.subrole {
            Some(sub) => {
                let d = self.role_def_mut(&role.role).ok_or_else(|| not_found(role.label()))?;
                let n = d.subroles.len();
                d.subroles.retain(|s| !s.eq_ignore_ascii_case(sub));
                if n == d.subroles.len() {
                    return Err(not_found(role.label()));
                }
            }
            None => {
                if !matches!(role.role, RoleKind::Custom { .. }) {
                    return Err(invalid("built-in roles can't be removed"));
                }
                let n = self.audio_roles.len();
                self.audio_roles.retain(|d| !d.role.same(&role.role));
                if n == self.audio_roles.len() {
                    return Err(not_found(role.label()));
                }
            }
        }
        let fix = |r: &mut Option<AudioRole>| {
            if let Some(x) = r {
                if role.subrole.is_some() && x.same(role) {
                    x.subrole = None;
                } else if role.subrole.is_none() && x.role.same(&role.role) {
                    *r = None;
                }
            }
        };
        for s in &mut self.sequences {
            for t in s.tracks_mut() {
                fix(&mut t.role);
            }
            let mut kept = Vec::new();
            for r in std::mem::take(&mut s.item_roles) {
                let mut o = Some(r.role);
                fix(&mut o);
                if let Some(role) = o {
                    kept.push(ItemRole { item: r.item, role });
                }
            }
            s.item_roles = kept;
        }
        Ok(())
    }

    /// Set (or clear) the role of an audio track.
    pub fn set_track_role(&mut self, seq: SequenceId, track: TrackId, role: Option<AudioRole>) -> EditResult<()> {
        let kind = self.seq(seq)?.track(track).ok_or_else(|| not_found(track))?.kind;
        if kind != TrackKind::Audio {
            return Err(invalid("roles go on audio tracks"));
        }
        let role = role.map(|r| self.define_audio_role(&r)).transpose()?;
        self.seq_mut(seq)?.track_mut(track).unwrap().role = role;
        Ok(())
    }

    /// Set (or clear, falling back to the track's role) the role of items on audio tracks.
    pub fn set_items_role(&mut self, seq: SequenceId, items: &[ItemId], role: Option<AudioRole>) -> EditResult<()> {
        {
            let s = self.seq(seq)?;
            for id in items {
                let t = s.track_of(*id).ok_or_else(|| not_found(id))?;
                if t.kind != TrackKind::Audio {
                    return Err(invalid(format!("{id} isn't on an audio track")));
                }
            }
        }
        let role = role.map(|r| self.define_audio_role(&r)).transpose()?;
        self.prune_stale();
        let s = self.seq_mut(seq)?;
        s.item_roles.retain(|r| !items.contains(&r.item));
        if let Some(role) = role {
            for id in items {
                s.item_roles.push(ItemRole { item: *id, role: role.clone() });
            }
        }
        Ok(())
    }

    /// Items on audio tracks playing a role. With a subrole, only that subrole; without, the
    /// role and all its subroles.
    pub fn items_with_role(&self, seq: SequenceId, role: &AudioRole) -> EditResult<Vec<ItemId>> {
        let s = self.seq(seq)?;
        Ok(s.audio_tracks
            .iter()
            .flat_map(|t| t.items.iter())
            .filter(|i| {
                let r = s.effective_role(i.id).unwrap();
                role.matches(&r)
            })
            .map(|i| i.id)
            .collect())
    }

    /// The stems an export by roles makes. Disabled items are left out, and so are items on
    /// muted tracks unless `include_muted`. Stems with nothing in them are left out.
    pub fn stem_plan(&self, seq: SequenceId, split: StemSplit, include_muted: bool) -> EditResult<StemPlan> {
        let s = self.seq(seq)?;
        let mut stems: Vec<Stem> = Vec::new();
        for t in &s.audio_tracks {
            if t.muted && !include_muted {
                continue;
            }
            for it in t.items.iter().filter(|i| i.enabled) {
                let mut r = s.effective_role(it.id).unwrap();
                if split == StemSplit::Roles {
                    r.subrole = None;
                }
                let stem = match stems.iter_mut().position(|st| AudioRole { role: st.role.clone(), subrole: st.subrole.clone() }.same(&r)) {
                    Some(i) => &mut stems[i],
                    None => {
                        let mut file_suffix = file_part(r.role.name());
                        if let Some(sub) = &r.subrole {
                            file_suffix = format!("{file_suffix}-{}", file_part(sub));
                        }
                        stems.push(Stem { name: r.label(), file_suffix, role: r.role.clone(), subrole: r.subrole.clone(), items: Vec::new(), tracks: Vec::new() });
                        stems.last_mut().unwrap()
                    }
                };
                stem.items.push(it.id);
                if !stem.tracks.contains(&t.id) {
                    stem.tracks.push(t.id);
                }
            }
        }
        stems.sort_by_key(|st| (st.role.order(), st.subrole.as_ref().map(|x| x.to_lowercase())));
        Ok(StemPlan { sequence: seq, duration: s.duration(), split, stems })
    }

    pub(crate) fn validate_role_defs(&self, c: &mut Check) {
        for (i, d) in self.audio_roles.iter().enumerate() {
            let dn = format!("audio role {}", d.role.name());
            if d.role.name().trim().is_empty() {
                c.err(format!("{dn} has no name"));
            }
            if let RoleKind::Custom { name } = &d.role {
                if !matches!(RoleKind::from_name(name), RoleKind::Custom { .. }) {
                    c.err(format!("{dn}: a custom role has a built-in name"));
                }
            }
            if self.audio_roles[..i].iter().any(|o| o.role.same(&d.role)) {
                c.err(format!("{dn} is declared twice"));
            }
            for (j, s) in d.subroles.iter().enumerate() {
                if s.trim().is_empty() {
                    c.err(format!("{dn} has an empty subrole"));
                }
                if d.subroles[..j].iter().any(|o| o.eq_ignore_ascii_case(s)) {
                    c.err(format!("{dn}: subrole {s} is declared twice"));
                }
            }
        }
    }

    fn role_declared(&self, r: &AudioRole) -> bool {
        let def = self.audio_roles.iter().find(|d| d.role.same(&r.role));
        let role_ok = !matches!(r.role, RoleKind::Custom { .. }) || def.is_some();
        let sub_ok = match &r.subrole {
            None => true,
            Some(s) => def.map(|d| d.subroles.iter().any(|x| x.eq_ignore_ascii_case(s))).unwrap_or(false),
        };
        role_ok && sub_ok
    }

    pub(crate) fn validate_roles_in(&self, s: &Sequence, c: &mut Check) {
        for t in s.tracks() {
            if let Some(r) = &t.role {
                let tn = format!("sequence {} track {}", s.name, t.name);
                if t.kind != TrackKind::Audio {
                    c.err(format!("{tn}: a video track has an audio role"));
                }
                if !self.role_declared(r) {
                    c.err(format!("{tn}: role {} isn't declared", r.label()));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        for r in &s.item_roles {
            let rn = format!("sequence {} item {} role", s.name, r.item);
            if !seen.insert(r.item) {
                c.err(format!("{rn}: item has two roles"));
            }
            if !self.role_declared(&r.role) {
                c.err(format!("{rn}: role {} isn't declared", r.role.label()));
            }
            if let Some(t) = s.track_of(r.item) {
                if t.kind != TrackKind::Audio {
                    c.err(format!("{rn}: item isn't on an audio track"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::PlaceMode;
    use crate::testutil::*;
    use crate::time::TimeRange;

    /// Camera clip (picture on V1, sound on A1) at 0, music on A2 at 0, a sound effect on A2 at
    /// 12 s.
    fn setup() -> (Project, SequenceId, ItemId, ItemId, ItemId, ItemId, Vec<TrackId>) {
        let (mut p, seq, m) = project();
        let music = add_media(&mut p, "music", 30.0, false, 1);
        let boom = add_media(&mut p, "boom", 2.0, false, 1);
        let (v, a) = tracks(&p, seq);
        let cam = p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, secs(10.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
        let mu = p.add_clip(seq, music, Some(TimeRange::at(Time::ZERO, secs(10.0))), Time::ZERO, None, Some(a[1]), PlaceMode::Overwrite).unwrap()[0];
        let fx = p.add_clip(seq, boom, None, secs(12.0), None, Some(a[1]), PlaceMode::Overwrite).unwrap()[0];
        (p, seq, cam[0], cam[1], mu, fx, a)
    }

    #[test]
    fn track_and_item_roles_and_fallbacks() {
        let (mut p, seq, vid, cam, mu, fx, a) = setup();
        let s = p.seq(seq).unwrap();
        assert_eq!(s.effective_role(cam), Some(AudioRole::dialogue()));
        assert_eq!(s.effective_role(vid), None);
        p.set_track_role(seq, a[1], Some(AudioRole::music().sub("Score"))).unwrap();
        p.set_items_role(seq, &[fx], Some(AudioRole::effects().sub("Hits"))).unwrap();
        assert_valid(&p);
        let s = p.seq(seq).unwrap();
        assert_eq!(s.effective_role(mu).unwrap().label(), "Music: Score");
        assert_eq!(s.effective_role(fx).unwrap().label(), "Effects: Hits");
        assert_eq!(p.items_with_role(seq, &AudioRole::music()).unwrap(), vec![mu]);
        assert_eq!(p.items_with_role(seq, &AudioRole::effects().sub("hits")).unwrap(), vec![fx]);
        // Clearing the item's role falls back to the track's.
        p.set_items_role(seq, &[fx], None).unwrap();
        assert_eq!(p.seq(seq).unwrap().effective_role(fx).unwrap().label(), "Music: Score");
        // Not on video.
        let (v, _) = tracks(&p, seq);
        assert!(p.set_track_role(seq, v[0], Some(AudioRole::music())).is_err());
        assert!(p.set_items_role(seq, &[vid], Some(AudioRole::music())).is_err());
        assert_valid(&p);
    }

    #[test]
    fn declaring_custom_roles_and_removing() {
        let (mut p, seq, _, cam, _, fx, a) = setup();
        p.set_items_role(seq, &[fx], Some(AudioRole::custom("Foley").sub("Steps"))).unwrap();
        // Same name in another case uses the declared spelling.
        p.set_items_role(seq, &[cam], Some(AudioRole::custom("foley").sub("STEPS"))).unwrap();
        assert_eq!(p.seq(seq).unwrap().effective_role(cam).unwrap().label(), "Foley: Steps");
        assert!(p.define_audio_role(&AudioRole::custom("music")).is_err());
        p.set_track_role(seq, a[1], Some(AudioRole::dialogue().sub("Interview"))).unwrap();
        p.set_audio_role_color(&RoleKind::Custom { name: "Foley".into() }, Label::Green).unwrap();
        let list: Vec<String> = p.audio_role_list().iter().map(|r| r.label()).collect();
        assert_eq!(list, vec!["Dialogue", "Dialogue: Interview", "Music", "Effects", "Ambience", "Foley", "Foley: Steps"]);
        assert_valid(&p);
        // Removing a subrole leaves the plain role; removing the role clears it.
        p.remove_audio_role(&AudioRole::custom("foley").sub("steps")).unwrap();
        assert_eq!(p.seq(seq).unwrap().effective_role(fx).unwrap().label(), "Foley");
        p.remove_audio_role(&AudioRole::custom("Foley")).unwrap();
        assert_eq!(p.seq(seq).unwrap().effective_role(fx).unwrap().label(), "Dialogue: Interview");
        assert!(p.remove_audio_role(&AudioRole::music()).is_err());
        p.remove_audio_role(&AudioRole::dialogue().sub("Interview")).unwrap();
        assert_eq!(p.seq(seq).unwrap().track(a[1]).unwrap().role, Some(AudioRole::dialogue()));
        assert_valid(&p);
    }

    #[test]
    fn stems_cover_every_audible_item_once() {
        let (mut p, seq, _, cam, mu, fx, a) = setup();
        p.set_track_role(seq, a[1], Some(AudioRole::music().sub("Score"))).unwrap();
        p.set_items_role(seq, &[fx], Some(AudioRole::effects())).unwrap();
        p.set_items_role(seq, &[cam], Some(AudioRole::dialogue().sub("Host Mic"))).unwrap();
        let plan = p.stem_plan(seq, StemSplit::Roles, false).unwrap();
        let names: Vec<&str> = plan.stems.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Dialogue", "Music", "Effects"]);
        assert_eq!(plan.stems[0].items, vec![cam]);
        assert_eq!(plan.stems[1].items, vec![mu]);
        assert_eq!(plan.stems[2].tracks, vec![a[1]]);
        assert_eq!(plan.duration, secs(14.0));
        let sub = p.stem_plan(seq, StemSplit::Subroles, false).unwrap();
        let files: Vec<&str> = sub.stems.iter().map(|s| s.file_suffix.as_str()).collect();
        assert_eq!(files, vec!["dialogue-host-mic", "music-score", "effects"]);
        // Muted tracks and disabled items stay out unless asked.
        p.update_track(seq, a[1], |t| t.muted = true).unwrap();
        p.set_items_enabled(seq, &[cam], false).unwrap();
        assert!(p.stem_plan(seq, StemSplit::Roles, false).unwrap().stems.is_empty());
        assert_eq!(p.stem_plan(seq, StemSplit::Roles, true).unwrap().stems.len(), 2);
        let j = serde_json::to_string(&plan).unwrap();
        assert!(j.contains("\"file_suffix\":\"dialogue\""));
    }

    #[test]
    fn housekeeping_and_validate() {
        let (mut p, seq, _, cam, _, fx, a) = setup();
        p.set_items_role(seq, &[fx], Some(AudioRole::effects().sub("Hits"))).unwrap();
        p.set_track_role(seq, a[0], Some(AudioRole::custom("VO"))).unwrap();
        let copy = p.duplicate_sequence(seq, None).unwrap();
        assert_valid(&p);
        let c = p.seq(copy).unwrap();
        let cfx = c.audio_tracks[1].items[1].id;
        assert_eq!(c.effective_role(cfx).unwrap().label(), "Effects: Hits");
        assert_eq!(c.effective_role(c.audio_tracks[0].items[0].id).unwrap().label(), "VO");
        // A deleted item leaves a stale role: valid, then pruned.
        p.remove_items(seq, &[fx], false).unwrap();
        assert_valid(&p);
        p.prune_stale();
        assert!(p.seq(seq).unwrap().item_roles.is_empty());
        let mut bad = p.clone();
        bad.seq_mut(seq).unwrap().item_roles.push(ItemRole { item: cam, role: AudioRole::custom("Nope") });
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("isn't declared")));
        let mut bad = p.clone();
        let v1 = bad.seq(seq).unwrap().video_tracks[0].id;
        bad.seq_mut(seq).unwrap().track_mut(v1).unwrap().role = Some(AudioRole::music());
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("video track has an audio role")));
        let mut bad = p.clone();
        bad.audio_roles.push(RoleDef { role: RoleKind::Custom { name: "vo".into() }, subroles: vec![], color: Label::None });
        assert!(bad.validate().unwrap_err().iter().any(|e| e.contains("declared twice")));
        let j = p.to_json();
        assert_eq!(Project::from_json(&j).unwrap(), p);
    }
}
