//! AI masks on effects: put a finished matte (person or object, from `razor-segment`) on an
//! effect's mask, swap it for a re-run or re-refined one, or take it off.
//!
//! The matte folder is keyed to the media and a source range, so it follows the clip through
//! trims and slips: the compositor samples it at the layer's source time. These ops only check
//! that the item really shows that media.

use crate::ids::*;
use crate::matte::{MattePrompt, MatteRefine};
use crate::project::Project;
use crate::registry;
use crate::sequence::*;
use crate::{EditError, EditResult};

fn not_found(what: impl std::fmt::Display) -> EditError {
    EditError::NotFound(what.to_string())
}

impl Project {
    fn matte_item(&mut self, seq: SequenceId, item: ItemId, prompt: &MattePrompt) -> EditResult<&mut Item> {
        if !prompt.is_valid() {
            return Err(EditError::Invalid("the AI mask needs a source range (and an include click or a box for objects)".into()));
        }
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let it = s.item_mut(item).ok_or_else(|| not_found(item))?;
        let check = match &it.kind {
            ItemKind::Media { media, stream: Stream::Video, .. } if *media == prompt.media => Ok(()),
            ItemKind::Media { stream: Stream::Video, .. } => Err(EditError::Invalid("that matte was made from different media".into())),
            _ => Err(EditError::Invalid("AI masks go on video clips".into())),
        };
        check.map(|_| it)
    }

    /// Limit an effect on a video clip to an AI matte. Adds the shape to the effect's mask
    /// (creating the mask when there is none) and returns the shape's index. `matte_dir` is the
    /// finished matte folder (`razor_segment::SegmentResult::dir`).
    pub fn add_matte_mask(
        &mut self,
        seq: SequenceId,
        item: ItemId,
        effect: EffectId,
        matte_dir: &str,
        prompt: MattePrompt,
        refine: MatteRefine,
        mode: MaskMode,
    ) -> EditResult<usize> {
        if matte_dir.is_empty() {
            return Err(EditError::Invalid("no matte folder".into()));
        }
        let it = self.matte_item(seq, item, &prompt)?;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let mut shape = MaskShape::matte(matte_dir, prompt, refine.clamped());
        shape.mode = mode;
        let mask = e.mask.get_or_insert_with(|| Mask { shapes: Vec::new() });
        mask.shapes.push(shape);
        Ok(mask.shapes.len() - 1)
    }

    /// Swap the matte on an existing AI mask shape: a re-run (new clicks or range, pass the new
    /// prompt) or a re-refine (same prompt, new refine). Live feather, expansion, opacity, mode
    /// and invert on the shape stay as they were.
    pub fn set_matte_mask(
        &mut self,
        seq: SequenceId,
        item: ItemId,
        effect: EffectId,
        shape: usize,
        matte_dir: &str,
        prompt: Option<MattePrompt>,
        refine: MatteRefine,
    ) -> EditResult<()> {
        if matte_dir.is_empty() {
            return Err(EditError::Invalid("no matte folder".into()));
        }
        let current = {
            let s = self.seq(seq)?;
            let it = s.item(item).ok_or_else(|| not_found(item))?;
            let e = it.effects.iter().find(|e| e.id == effect).ok_or_else(|| not_found(effect))?;
            let sh = e.mask.as_ref().and_then(|m| m.shapes.get(shape)).ok_or_else(|| not_found(format!("mask shape {shape}")))?;
            if sh.kind != MaskKind::Matte {
                return Err(EditError::Invalid("that mask shape is not an AI mask".into()));
            }
            sh.matte_prompt.clone()
        };
        let prompt = prompt.or(current).ok_or_else(|| EditError::Invalid("the AI mask has no prompt".into()))?;
        let it = self.matte_item(seq, item, &prompt)?;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let sh = &mut e.mask.as_mut().expect("checked above").shapes[shape];
        sh.matte = Some(matte_dir.to_string());
        sh.matte_prompt = Some(prompt);
        sh.matte_refine = refine.clamped();
        Ok(())
    }

    /// Take an AI mask shape off an effect. The mask goes away with its last shape.
    pub fn remove_matte_mask(&mut self, seq: SequenceId, item: ItemId, effect: EffectId, shape: usize) -> EditResult<()> {
        let s = self.seq_mut(seq)?;
        if s.track_of(item).map(|t| t.locked).unwrap_or(false) {
            return Err(EditError::Locked);
        }
        let it = s.item_mut(item).ok_or_else(|| not_found(item))?;
        let e = it.effect_by_id_mut(effect).ok_or_else(|| not_found(effect))?;
        let mask = e.mask.as_mut().ok_or_else(|| not_found("mask"))?;
        match mask.shapes.get(shape) {
            Some(sh) if sh.kind == MaskKind::Matte => {}
            Some(_) => return Err(EditError::Invalid("that mask shape is not an AI mask".into())),
            None => return Err(not_found(format!("mask shape {shape}"))),
        }
        mask.shapes.remove(shape);
        if mask.shapes.is_empty() {
            e.mask = None;
        }
        Ok(())
    }

    /// Add a video effect limited to an AI matte in one step: blur or grade the person, or
    /// (with `invert`) everything but them. Returns the new effect and the shape index.
    pub fn add_matte_effect(
        &mut self,
        seq: SequenceId,
        item: ItemId,
        kind: &str,
        matte_dir: &str,
        prompt: MattePrompt,
        refine: MatteRefine,
        invert: bool,
    ) -> EditResult<(EffectId, usize)> {
        let d = registry::get(kind).ok_or_else(|| not_found(format!("effect {kind}")))?;
        if d.kind != registry::EffectKind::Video {
            return Err(EditError::Invalid(format!("{kind} is not a video effect")));
        }
        self.matte_item(seq, item, &prompt)?;
        let effect = self.add_effect(seq, item, kind, None)?;
        let shape = self.add_matte_mask(seq, item, effect, matte_dir, prompt, refine, MaskMode::Add)?;
        if invert {
            let it = self.seq_mut(seq)?.item_mut(item).expect("checked above");
            let e = it.effect_by_id_mut(effect).expect("just added");
            e.mask.as_mut().expect("just added").shapes[shape].invert = true;
        }
        Ok((effect, shape))
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    fn project_with_clip() -> (Project, SequenceId, ItemId, MediaId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let media: MediaId = p.alloc();
        p.media.push(MediaItem {
            id: media,
            path: "C:/clip.mp4".into(),
            name: "clip".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: Time::from_secs(20.0),
                video: Some(VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() }),
                audio: vec![],
                container: "mp4".into(),
                creation_time: None,
                timecode: None,
                file_size: 1,
            },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        let track = p.sequence(seq).unwrap().video_tracks[0].id;
        let item: ItemId = p.alloc();
        let effects = p.intrinsic_effects(true, false);
        p.sequence_mut(seq).unwrap().track_mut(track).unwrap().items.push(Item {
            id: item,
            name: "clip".into(),
            start: Time::ZERO,
            duration: Time::from_secs(10.0),
            kind: ItemKind::Media { media, source_in: Time::from_secs(2.0), speed: Speed::default(), stream: Stream::Video },
            effects,
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        });
        (p, seq, item, media)
    }

    fn opacity_id(p: &Project, seq: SequenceId, item: ItemId) -> EffectId {
        p.sequence(seq).unwrap().item(item).unwrap().effect("razor.opacity").unwrap().id
    }

    #[test]
    fn matte_mask_round_trip_and_undo() {
        let (mut p, seq, item, media) = project_with_clip();
        let op = opacity_id(&p, seq, item);
        let range = TimeRange::new(Time::from_secs(2.0), Time::from_secs(12.0));
        let prompt = MattePrompt::person(media, range);
        let mut h = History::default();
        let shape = h
            .apply("Person mask", &mut p, |p| p.add_matte_mask(seq, item, op, "F:/cache/m1", prompt.clone(), MatteRefine::suggested(MatteKind::Person), MaskMode::Add))
            .unwrap();
        assert_eq!(shape, 0);
        let e = p.sequence(seq).unwrap().item(item).unwrap().effect("razor.opacity").unwrap().clone();
        let sh = &e.mask.as_ref().unwrap().shapes[0];
        assert_eq!(sh.kind, MaskKind::Matte);
        assert_eq!(sh.matte.as_deref(), Some("F:/cache/m1"));
        assert_eq!(sh.matte_prompt.as_ref(), Some(&prompt));
        assert_eq!(sh.matte_refine.temporal, 0.5);

        // Saves and loads, and the frame graph hands the compositor the matte folder.
        let back = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(back, p);
        let r = graph::resolve_effect(&e, Time::from_secs(1.0));
        assert_eq!(r.mask.unwrap().shapes[0].matte.as_ref().unwrap().0, "F:/cache/m1");

        // Re-refine swaps the folder and keeps the prompt.
        let new_refine = MatteRefine { feather: 3.0, ..MatteRefine::default() };
        h.apply("Refine", &mut p, |p| p.set_matte_mask(seq, item, op, 0, "F:/cache/m2", None, new_refine.clone())).unwrap();
        let sh = p.sequence(seq).unwrap().item(item).unwrap().effect("razor.opacity").unwrap().mask.as_ref().unwrap().shapes[0].clone();
        assert_eq!(sh.matte.as_deref(), Some("F:/cache/m2"));
        assert_eq!(sh.matte_refine, new_refine);
        assert_eq!(sh.matte_prompt.as_ref(), Some(&prompt));

        h.apply("Remove", &mut p, |p| p.remove_matte_mask(seq, item, op, 0)).unwrap();
        assert!(p.sequence(seq).unwrap().item(item).unwrap().effect("razor.opacity").unwrap().mask.is_none());
        h.undo(&mut p);
        h.undo(&mut p);
        h.undo(&mut p);
        assert!(p.sequence(seq).unwrap().item(item).unwrap().effect("razor.opacity").unwrap().mask.is_none());
    }

    #[test]
    fn matte_mask_checks() {
        let (mut p, seq, item, media) = project_with_clip();
        let op = opacity_id(&p, seq, item);
        let range = TimeRange::new(Time::from_secs(2.0), Time::from_secs(12.0));
        // Wrong media.
        let other = MattePrompt::person(MediaId(9999), range);
        assert!(matches!(p.add_matte_mask(seq, item, op, "x", other, MatteRefine::default(), MaskMode::Add), Err(EditError::Invalid(_))));
        // Object prompt without an include click.
        let bad = MattePrompt::object(media, range, Time::from_secs(3.0), vec![MattePoint { x: 0.5, y: 0.5, include: false }], None);
        assert!(p.add_matte_mask(seq, item, op, "x", bad, MatteRefine::default(), MaskMode::Add).is_err());
        // Locked track.
        let track = p.sequence(seq).unwrap().video_tracks[0].id;
        p.update_track(seq, track, |t| t.locked = true).unwrap();
        assert_eq!(p.add_matte_mask(seq, item, op, "x", MattePrompt::person(media, range), MatteRefine::default(), MaskMode::Add), Err(EditError::Locked));
    }

    #[test]
    fn matte_effect_in_one_step() {
        let (mut p, seq, item, media) = project_with_clip();
        let range = TimeRange::new(Time::from_secs(2.0), Time::from_secs(12.0));
        let kind = registry::of_kind(registry::EffectKind::Video).find(|d| d.category != registry::Category::Intrinsic).map(|d| d.id);
        let Some(kind) = kind else { return };
        let (e, shape) = p.add_matte_effect(seq, item, kind, "F:/cache/m1", MattePrompt::person(media, range), MatteRefine::default(), true).unwrap();
        let it = p.sequence(seq).unwrap().item(item).unwrap();
        let fx = it.effects.iter().find(|x| x.id == e).unwrap();
        assert!(fx.mask.as_ref().unwrap().shapes[shape].invert);
    }

    #[test]
    fn old_mask_json_still_loads() {
        // A MaskShape saved before the AI mask fields existed.
        let j = r#"{"kind":"rect","rect":{"value":{"type":"points","v":[[0.1,0.1],[0.5,0.5]]}},"points":{"value":{"type":"points","v":[]}},"feather":{"value":{"type":"float","v":0.0}},"expansion":{"value":{"type":"float","v":0.0}},"opacity":{"value":{"type":"float","v":100.0}}}"#;
        let s: MaskShape = serde_json::from_str(j).unwrap();
        assert!(s.matte_prompt.is_none() && s.matte_refine.is_identity());
        // And the new fields stay out of files that don't use them.
        assert!(!serde_json::to_string(&s).unwrap().contains("matte_refine"));
    }
}
