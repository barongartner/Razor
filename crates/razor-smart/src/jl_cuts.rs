//! J and L cut suggestions for dialogue.
//!
//! At every straight cut on the picture track whose linked sound cuts at the same time, the
//! words on each side (source-time transcripts of the two clips) say whether speech crosses
//! the cut:
//!
//! - **Chopped outgoing word** (L cut): the outgoing clip's sound stops mid-word. Roll the sound
//!   cut later until the word finishes, so the sound trails the picture.
//! - **Chopped incoming word** (J cut): the incoming clip's sound starts mid-word. Roll the sound
//!   cut earlier to the word's start, so the sound leads the picture.
//! - **Next speaker leads** (J cut, style): the incoming speaker starts talking right after the
//!   cut and the outgoing side is quiet before it. Lead the picture by `lead` with the incoming
//!   sound (their breath and room tone first), the classic dialogue J.
//! - **Speech runs to the cut** (L cut, style): the outgoing speaker talks right up to the cut
//!   and the incoming side is quiet after it. Let the outgoing sound trail by `lead` so the
//!   last word's tail isn't clipped.
//!
//! A move never uncovers another word: it stops short of the next word in the revealed
//! source and never covers a word on the side that gives up sound. Each suggestion becomes a
//! roll edit (`MoveCuts`, not linked) on every audio track whose clips are linked to the two
//! picture clips, so picture stays put and sync holds inside each clip.

use razor_core::ops::smart::{CutMove, SmartEdit, SmartPlan};
use razor_core::{Item, ItemId, ItemKind, MediaId, Rate, Sequence, Time, TrackId, TrackKind, Word};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

fn yes() -> bool {
    true
}
fn d_lead() -> Time {
    Time::from_millis(330)
}
fn d_max_shift() -> Time {
    Time::from_secs(1.0)
}
fn d_pad() -> Time {
    Time::from_millis(80)
}
fn d_window() -> Time {
    Time::from_millis(600)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JlOptions {
    /// Fix words chopped by a cut.
    #[serde(default = "yes")]
    pub fix_chops: bool,
    /// Suggest J and L cuts where speech sits close to a cut.
    #[serde(default = "yes")]
    pub style: bool,
    /// How far a style J or L offsets sound from picture (8 frames at 24 fps).
    #[serde(default = "d_lead")]
    pub lead: Time,
    /// Longest move.
    #[serde(default = "d_max_shift")]
    pub max_shift: Time,
    /// Room left around words.
    #[serde(default = "d_pad")]
    pub pad: Time,
    /// "Close to the cut" for the style rules.
    #[serde(default = "d_window")]
    pub window: Time,
    /// Snap the new sound cuts to frames.
    #[serde(default)]
    pub rate: Option<Rate>,
}

impl Default for JlOptions {
    fn default() -> Self {
        JlOptions { fix_chops: true, style: true, lead: d_lead(), max_shift: d_max_shift(), pad: d_pad(), window: d_window(), rate: None }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JlKind {
    /// Sound leads picture (the sound cut moves earlier).
    J,
    /// Sound trails picture (the sound cut moves later).
    L,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JlReason {
    ChoppedOutgoing,
    ChoppedIncoming,
    NextSpeakerLeads,
    SpeechRunsToCut,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JlSuggestion {
    /// Picture cut (timeline).
    pub cut: Time,
    pub kind: JlKind,
    pub reason: JlReason,
    /// Where the sound cut goes, relative to the picture cut (negative = earlier).
    pub shift: Time,
    /// Picture clips either side.
    pub outgoing: ItemId,
    pub incoming: ItemId,
    /// Audio tracks whose cut moves.
    pub tracks: Vec<TrackId>,
    /// The word that decided it.
    pub word: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JlPlan {
    pub suggestions: Vec<JlSuggestion>,
    /// Cuts where speech crosses but nothing could be done, one line each.
    pub notes: Vec<String>,
}

impl JlPlan {
    pub fn to_plan(&self) -> SmartPlan {
        let moves: Vec<CutMove> = self
            .suggestions
            .iter()
            .flat_map(|s| s.tracks.iter().map(move |t| CutMove { track: *t, at: s.cut, to: s.cut + s.shift }))
            .collect();
        let mut p = SmartPlan::new("J and L cuts");
        if !moves.is_empty() {
            p.edits.push(SmartEdit::MoveCuts { moves, linked: false });
        }
        p
    }
}

/// Source time at the item's tail and head, for plain forward clips (speed changes are skipped).
fn plain(it: &Item) -> Option<(MediaId, Time, Time)> {
    let ItemKind::Media { media, source_in, speed, .. } = &it.kind else { return None };
    if speed.reverse || !speed.remap.is_empty() || (speed.rate - 1.0).abs() > 1e-9 {
        return None;
    }
    Some((*media, *source_in, *source_in + it.duration))
}

/// Suggest J and L cuts on the picture track `video`. `words` holds each media's transcript
/// in its own source time.
pub fn suggest_jl(seq: &Sequence, video: TrackId, words: &HashMap<MediaId, Vec<Word>>, opts: &JlOptions) -> JlPlan {
    let mut out = JlPlan::default();
    let Some(vt) = seq.track(video).filter(|t| t.kind == TrackKind::Video) else { return out };
    let empty: Vec<Word> = Vec::new();
    for pair in vt.items.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let t = a.end();
        if b.start != t || a.link.is_none() || b.link.is_none() {
            continue;
        }
        // Linked sound cutting at the same time.
        let mut tracks = Vec::new();
        let mut sound: Option<(&Item, &Item)> = None;
        for at in seq.audio_tracks.iter().filter(|x| !x.locked) {
            let o = at.items.iter().find(|i| i.end() == t && i.link == a.link);
            let n = at.items.iter().find(|i| i.start == t && i.link == b.link);
            if let (Some(o), Some(n)) = (o, n) {
                tracks.push(at.id);
                sound.get_or_insert((o, n));
            }
        }
        let Some((so, si)) = sound else { continue };
        let (Some((m_out, out_in, out_src)), Some((m_in, in_src, in_end))) = (plain(so), plain(si)) else { continue };
        let w_out = words.get(&m_out).unwrap_or(&empty);
        let w_in = words.get(&m_in).unwrap_or(&empty);
        // Outgoing: the last word begun before the cut, and the word after it in the source.
        let lo = w_out.partition_point(|w| w.start < out_src);
        let last = lo.checked_sub(1).map(|i| &w_out[i]).filter(|w| w.end > out_in);
        let after_out = w_out.get(lo);
        // Incoming: the first word still going at or after the cut, and the word before it.
        let fi = w_in.partition_point(|w| w.end <= in_src);
        let first = w_in.get(fi).filter(|w| w.start < in_end);
        let before_in = fi.checked_sub(1).map(|i| &w_in[i]);
        let to_tl_out = |s: Time| t + (s - out_src);
        let to_tl_in = |s: Time| t + (s - in_src);

        let chop_out = last.filter(|w| w.end > out_src);
        let chop_in = first.filter(|w| w.start < in_src);
        // Room the sound cut has each way without uncovering or covering a word.
        // Later: limited by the incoming first word (it must stay heard) and the next outgoing word.
        let mut room_later = opts.max_shift;
        if let Some(w) = first {
            room_later = room_later.min(to_tl_in(w.start) - t - opts.pad);
        }
        if let Some(w) = after_out {
            room_later = room_later.min(w.start - out_src - Time::from_millis(10));
        }
        // Earlier: limited by the outgoing last word and the incoming previous word.
        let mut room_earlier = opts.max_shift;
        if let Some(w) = last {
            room_earlier = room_earlier.min(t - to_tl_out(w.end) - opts.pad);
        }
        if let Some(w) = before_in {
            room_earlier = room_earlier.min(in_src - w.end - Time::from_millis(10));
        }
        let frame = |x: Time, up: bool| match opts.rate {
            Some(r) => {
                let f = x.floor_frame(r);
                if up && f < x { f + r.frame_duration() } else { f }
            }
            None => x,
        };
        let mut push = |kind: JlKind, reason: JlReason, shift: Time, w: &Word| {
            out.suggestions.push(JlSuggestion { cut: t, kind, reason, shift, outgoing: a.id, incoming: b.id, tracks: tracks.clone(), word: w.text.clone() });
        };
        match (chop_out, chop_in) {
            (Some(_), Some(_)) if opts.fix_chops => {
                out.notes.push(format!("cut at {t}: words chopped on both sides, a roll can't fix both"));
            }
            (Some(w), None) if opts.fix_chops => {
                let need = frame(t + (w.end - out_src) + opts.pad, true) - t;
                let need_min = w.end - out_src;
                let d = need.min(frame(t + room_later, false) - t);
                if d >= need_min && d > Time::ZERO {
                    push(JlKind::L, JlReason::ChoppedOutgoing, d, w);
                } else {
                    out.notes.push(format!("cut at {t}: \"{}\" is chopped but the next words leave no room to finish it", w.text));
                }
            }
            (None, Some(w)) if opts.fix_chops => {
                let need = t - frame(t - (in_src - w.start) - opts.pad, false);
                let need_min = in_src - w.start;
                let d = need.min(t - frame(t - room_earlier, true));
                if d >= need_min && d > Time::ZERO {
                    push(JlKind::J, JlReason::ChoppedIncoming, -d, w);
                } else {
                    out.notes.push(format!("cut at {t}: \"{}\" is cut into but the outgoing words leave no room", w.text));
                }
            }
            (None, None) if opts.style => {
                let talks_to_cut = last.map(|w| t - to_tl_out(w.end) <= opts.window).unwrap_or(false);
                let talks_from_cut = first.map(|w| to_tl_in(w.start) - t <= opts.window).unwrap_or(false);
                if talks_from_cut && !talks_to_cut {
                    let d = opts.lead.min(room_earlier);
                    let d = t - frame(t - d, true);
                    if d >= opts.lead.scale(0.5) && d > Time::ZERO {
                        push(JlKind::J, JlReason::NextSpeakerLeads, -d, first.unwrap());
                    }
                } else if talks_to_cut && !talks_from_cut {
                    let d = opts.lead.min(room_later);
                    let d = frame(t + d, false) - t;
                    if d >= opts.lead.scale(0.5) && d > Time::ZERO {
                        push(JlKind::L, JlReason::SpeechRunsToCut, d, last.unwrap());
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::*;

    fn s(x: f64) -> Time {
        Time::from_secs(x)
    }
    fn w(t: &str, a: f64, b: f64) -> Word {
        Word { start: s(a), end: s(b), text: t.into() }
    }

    fn clip(id: u64, media: u64, start: f64, dur: f64, src: f64, link: u64, stream: Stream) -> Item {
        Item {
            id: ItemId(id),
            name: format!("c{id}"),
            start: s(start),
            duration: s(dur),
            kind: ItemKind::Media { media: MediaId(media), source_in: s(src), speed: Speed::default(), stream },
            effects: vec![],
            enabled: true,
            link: Some(LinkId(link)),
            group: None,
            label: Label::None,
            markers: vec![],
        }
    }

    /// Two linked clips cut at 10 s: A shows media 1 from 20 s, B shows media 2 from 40 s.
    fn seq() -> (Sequence, TrackId, TrackId) {
        let mut p = Project::new("jl");
        let sid = p.active_sequence.unwrap();
        let sq = p.sequence_mut(sid).unwrap();
        let (v, a) = (sq.video_tracks[0].id, sq.audio_tracks[0].id);
        sq.video_tracks[0].items = vec![clip(1, 1, 0.0, 10.0, 20.0, 100, Stream::Video), clip(2, 2, 10.0, 10.0, 40.0, 101, Stream::Video)];
        sq.audio_tracks[0].items = vec![clip(3, 1, 0.0, 10.0, 20.0, 100, Stream::Audio { index: 0 }), clip(4, 2, 10.0, 10.0, 40.0, 101, Stream::Audio { index: 0 })];
        (sq.clone(), v, a)
    }

    fn words(a: Vec<Word>, b: Vec<Word>) -> HashMap<MediaId, Vec<Word>> {
        HashMap::from([(MediaId(1), a), (MediaId(2), b)])
    }

    #[test]
    fn chopped_outgoing_word_makes_an_l_cut() {
        let (sq, v, a) = seq();
        // Media 1's "tonight" runs 29.8 to 30.3: the cut at source 30 chops it.
        let ws = words(vec![w("play", 29.0, 29.5), w("tonight", 29.8, 30.3), w("next", 31.5, 31.8)], vec![w("yeah", 41.5, 41.8)]);
        let p = suggest_jl(&sq, v, &ws, &JlOptions::default());
        assert_eq!(p.suggestions.len(), 1, "{p:?}");
        let x = &p.suggestions[0];
        assert_eq!((x.kind, x.reason, x.cut), (JlKind::L, JlReason::ChoppedOutgoing, s(10.0)));
        assert_eq!(x.shift, s(0.38));
        assert_eq!(x.tracks, vec![a]);
        let plan = p.to_plan();
        assert_eq!(plan.edits, vec![SmartEdit::MoveCuts { moves: vec![CutMove { track: a, at: s(10.0), to: s(10.38) }], linked: false }]);
    }

    #[test]
    fn chopped_incoming_word_makes_a_j_cut() {
        let (sq, _, _) = seq();
        let v = sq.video_tracks[0].id;
        let ws = words(vec![w("so", 28.0, 28.4)], vec![w("hello", 39.7, 40.2), w("there", 40.3, 40.6)]);
        let p = suggest_jl(&sq, v, &ws, &JlOptions { rate: Some(Rate::FPS_25), ..Default::default() });
        let x = &p.suggestions[0];
        assert_eq!((x.kind, x.reason), (JlKind::J, JlReason::ChoppedIncoming));
        // 0.3 s of word + 0.08 pad = 0.38, floored to the frame before: 0.4 s earlier.
        assert_eq!(x.shift, s(-0.4));
        assert_eq!(x.word, "hello");
    }

    #[test]
    fn no_room_means_a_note_not_a_move() {
        let (sq, v, _) = seq();
        // Chopped word followed straight away by another: finishing it would reveal "again".
        let ws = words(vec![w("tonight", 29.8, 30.3), w("again", 30.3, 30.6)], vec![]);
        let p = suggest_jl(&sq, v, &ws, &JlOptions::default());
        assert!(p.suggestions.is_empty());
        assert_eq!(p.notes.len(), 1);
        // Both sides chopped.
        let ws = words(vec![w("tonight", 29.8, 30.3)], vec![w("hello", 39.7, 40.2)]);
        let p = suggest_jl(&sq, v, &ws, &JlOptions::default());
        assert!(p.suggestions.is_empty() && p.notes[0].contains("both sides"));
        // Incoming speech starts right away: an L can't cover it.
        let ws = words(vec![w("tonight", 29.8, 30.3)], vec![w("yes", 40.1, 40.4)]);
        let p = suggest_jl(&sq, v, &ws, &JlOptions::default());
        assert!(p.suggestions.is_empty(), "{p:?}");
    }

    #[test]
    fn style_j_and_l() {
        let (sq, v, _) = seq();
        // A quiet for 2 s before the cut, B talks 0.3 s after it: J.
        let ws = words(vec![w("done", 27.5, 28.0)], vec![w("well", 40.3, 40.6)]);
        let p = suggest_jl(&sq, v, &ws, &JlOptions::default());
        let x = &p.suggestions[0];
        assert_eq!((x.kind, x.reason, x.shift), (JlKind::J, JlReason::NextSpeakerLeads, s(-0.33)));
        // A talks to 0.2 s before the cut, B quiet for 2 s: L.
        let ws = words(vec![w("done", 29.4, 29.8)], vec![w("well", 42.0, 42.3)]);
        let p = suggest_jl(&sq, v, &ws, &JlOptions::default());
        let x = &p.suggestions[0];
        assert_eq!((x.kind, x.reason, x.shift), (JlKind::L, JlReason::SpeechRunsToCut, s(0.33)));
        // Tight back-and-forth: leave it.
        let ws = words(vec![w("done", 29.4, 29.8)], vec![w("well", 40.2, 40.5)]);
        assert!(suggest_jl(&sq, v, &ws, &JlOptions::default()).suggestions.is_empty());
        // Style off.
        let ws = words(vec![w("done", 27.5, 28.0)], vec![w("well", 40.3, 40.6)]);
        assert!(suggest_jl(&sq, v, &ws, &JlOptions { style: false, ..Default::default() }).suggestions.is_empty());
    }

    #[test]
    fn skips_unlinked_and_speed_changed_clips() {
        let (mut sq, v, _) = seq();
        let ws = words(vec![w("tonight", 29.8, 30.3)], vec![]);
        if let ItemKind::Media { speed, .. } = &mut sq.audio_tracks[0].items[0].kind {
            speed.rate = 2.0;
        }
        assert!(suggest_jl(&sq, v, &ws, &JlOptions::default()).suggestions.is_empty());
        let (mut sq, v, _) = seq();
        sq.audio_tracks[0].items[1].link = None;
        assert!(suggest_jl(&sq, v, &ws, &JlOptions::default()).suggestions.is_empty());
    }

    #[test]
    fn an_hour_of_cuts_is_fast() {
        let (mut sq, v, _) = seq();
        let n = 1200;
        sq.video_tracks[0].items = (0..n).map(|i| clip(i * 2 + 10, i % 2 + 1, i as f64 * 3.0, 3.0, 100.0 + i as f64 * 3.0, 1000 + i, Stream::Video)).collect();
        sq.audio_tracks[0].items = (0..n).map(|i| clip(i * 2 + 11, i % 2 + 1, i as f64 * 3.0, 3.0, 100.0 + i as f64 * 3.0, 1000 + i, Stream::Audio { index: 0 })).collect();
        let mk = |off: f64| (0..20000).map(|k| w("word", 100.0 + off + k as f64 * 0.4, 100.0 + off + k as f64 * 0.4 + 0.3)).collect::<Vec<_>>();
        let ws = words(mk(0.0), mk(0.15));
        let t0 = std::time::Instant::now();
        let p = suggest_jl(&sq, v, &ws, &JlOptions::default());
        let took = t0.elapsed();
        eprintln!("j/l, 1200 cuts: {took:?}, {} suggestions", p.suggestions.len());
        assert!(p.suggestions.len() + p.notes.len() > 1000);
        assert!(took.as_secs_f64() < 0.2, "{took:?}");
    }
}
