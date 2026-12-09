//! Premiere label colors. Clips and bin items carry `asl.clip.label.name` =
//! `BE.Prefs.LabelColors.N` (and a cached color that goes stale), where N indexes Premiere's
//! sixteen-color label palette. Every item gets a label in Premiere, so only labels that differ
//! from the default for that kind of item come across (Razor's default is no label).

use razor_core::Label;

/// Premiere's default label palette, in index order, with the nearest Razor label.
pub const PALETTE: [(&str, Label); 16] = [
    ("Violet", Label::Purple),
    ("Iris", Label::Blue),
    ("Caribbean", Label::Cyan),
    ("Lavender", Label::Pink),
    ("Cerulean", Label::Blue),
    ("Forest", Label::Green),
    ("Rose", Label::Red),
    ("Mango", Label::Orange),
    ("Purple", Label::Purple),
    ("Blue", Label::Blue),
    ("Teal", Label::Cyan),
    ("Magenta", Label::Pink),
    ("Tan", Label::Yellow),
    ("Green", Label::Green),
    ("Brown", Label::Orange),
    ("Yellow", Label::Yellow),
];

/// What Premiere gives each kind of item by default.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ItemType {
    Video,
    Audio,
    Still,
    Sequence,
    Other,
}

pub fn default_index(t: ItemType) -> Option<usize> {
    match t {
        ItemType::Video => Some(1),
        ItemType::Audio => Some(2),
        ItemType::Still => Some(3),
        ItemType::Sequence => Some(5),
        ItemType::Other => None,
    }
}

/// Index from `BE.Prefs.LabelColors.N`.
pub fn index_of(name: &str) -> Option<usize> {
    name.trim().rsplit('.').next()?.parse::<usize>().ok().filter(|i| *i < 16)
}

/// The Razor label for a stored Premiere label, or `None` when it's the default for the kind.
pub fn label_for(name: Option<&str>, t: ItemType) -> Label {
    let Some(i) = name.and_then(index_of) else { return Label::None };
    if default_index(t) == Some(i) {
        return Label::None;
    }
    PALETTE[i].1
}

/// Nearest Razor label to an 8-bit RGB color, by hue (grays stay gray).
pub fn nearest_rgb(r: f64, g: f64, b: f64) -> Label {
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    if mx - mn < 30.0 {
        return Label::Gray;
    }
    let d = mx - mn;
    let h = if mx == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    match h {
        h if !(15.0..345.0).contains(&h) => Label::Red,
        h if h < 45.0 => Label::Orange,
        h if h < 70.0 => Label::Yellow,
        h if h < 160.0 => Label::Green,
        h if h < 200.0 => Label::Cyan,
        h if h < 255.0 => Label::Blue,
        h if h < 290.0 => Label::Purple,
        _ => Label::Pink,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(index_of("BE.Prefs.LabelColors.5"), Some(5));
        assert_eq!(label_for(Some("BE.Prefs.LabelColors.1"), ItemType::Video), Label::None);
        assert_eq!(label_for(Some("BE.Prefs.LabelColors.6"), ItemType::Video), Label::Red);
        assert_eq!(label_for(Some("BE.Prefs.LabelColors.3"), ItemType::Still), Label::None);
        assert_eq!(label_for(Some("BE.Prefs.LabelColors.7"), ItemType::Audio), Label::Orange);
        assert_eq!(label_for(None, ItemType::Audio), Label::None);
        assert_eq!(nearest_rgb(255.0, 0.0, 0.0), Label::Red);
        assert_eq!(nearest_rgb(0.0, 200.0, 50.0), Label::Green);
        assert_eq!(nearest_rgb(30.0, 80.0, 230.0), Label::Blue);
        assert_eq!(nearest_rgb(128.0, 128.0, 128.0), Label::Gray);
    }
}
