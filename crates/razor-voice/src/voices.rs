//! The voices the Speech Generator ships. All are Kokoro-82M v1.0 voice packs; the grades are
//! the ones hexgrad publishes for each voice's training data quality (A is best), which track how
//! natural it sounds. Only these voices are downloaded to the helper by `helper/voice/setup.sh`.

use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gender {
    Female,
    Male,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    American,
    British,
}

impl Accent {
    /// Kokoro's language code: picks the G2P (American or British English pronunciation).
    pub fn lang_code(self) -> &'static str {
        match self {
            Accent::American => "a",
            Accent::British => "b",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Voice {
    /// Kokoro voice id, e.g. `af_heart`.
    pub id: &'static str,
    /// What the voice picker shows.
    pub name: &'static str,
    pub gender: Gender,
    pub accent: Accent,
    /// hexgrad's quality grade for the voice (A, A-, B-, C+, C).
    pub grade: &'static str,
    /// One line for the picker.
    pub blurb: &'static str,
}

impl Voice {
    pub fn lang_code(&self) -> &'static str {
        self.accent.lang_code()
    }
    /// "American female", "British male".
    pub fn kind(&self) -> String {
        let a = match self.accent {
            Accent::American => "American",
            Accent::British => "British",
        };
        let g = match self.gender {
            Gender::Female => "female",
            Gender::Male => "male",
        };
        format!("{a} {g}")
    }
}

const fn v(id: &'static str, name: &'static str, gender: Gender, accent: Accent, grade: &'static str, blurb: &'static str) -> Voice {
    Voice { id, name, gender, accent, grade, blurb }
}

use Accent::*;
use Gender::*;

/// Best first within each group. The first voice is the default.
pub const VOICES: &[Voice] = &[
    v("af_heart", "Heart", Female, American, "A", "Warm and clear. The best voice Kokoro has; the default."),
    v("af_bella", "Bella", Female, American, "A-", "Bright and upbeat. Good for promo reels."),
    v("af_nicole", "Nicole", Female, American, "B-", "Soft and breathy, almost a whisper, and about 60% slower than the rest. Calm explainers; try rate 1.3 for reels."),
    v("af_sarah", "Sarah", Female, American, "C+", "Even and plain. Tutorials and walkthroughs."),
    v("am_michael", "Michael", Male, American, "C+", "Steady, mid-pitched narrator. The default male voice."),
    v("am_fenrir", "Fenrir", Male, American, "C+", "Deeper and punchier. Trailers and hype."),
    v("am_puck", "Puck", Male, American, "C+", "Lighter and quick. Casual app videos."),
    v("bf_emma", "Emma", Female, British, "B-", "Clear British read. The best British voice."),
    v("bf_isabella", "Isabella", Female, British, "C", "Softer British read."),
    v("bm_george", "George", Male, British, "C", "Older British narrator, documentary feel."),
    v("bm_fable", "Fable", Male, British, "C", "Younger British storyteller."),
];

pub fn all() -> &'static [Voice] {
    VOICES
}

pub fn default_voice() -> &'static Voice {
    &VOICES[0]
}

/// Look a voice up by its id (`af_heart`) or picker name (`Heart`), ignoring case.
pub fn find(id_or_name: &str) -> Option<&'static Voice> {
    let k = id_or_name.trim();
    VOICES.iter().find(|v| v.id.eq_ignore_ascii_case(k) || v.name.eq_ignore_ascii_case(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog() {
        assert_eq!(default_voice().id, "af_heart");
        assert_eq!(find("heart").unwrap().id, "af_heart");
        assert_eq!(find("BM_GEORGE").unwrap().name, "George");
        assert!(find("am_santa").is_none());
        // Ids say their own accent and gender, Kokoro style.
        for v in all() {
            let mut c = v.id.chars();
            assert_eq!(c.next().unwrap().to_string(), v.lang_code());
            assert_eq!(c.next().unwrap(), if v.gender == Gender::Female { 'f' } else { 'm' });
        }
        // Both accents and both genders are covered.
        for a in [Accent::American, Accent::British] {
            for g in [Gender::Female, Gender::Male] {
                assert!(all().iter().any(|v| v.accent == a && v.gender == g), "{a:?} {g:?}");
            }
        }
        assert_eq!(find("Emma").unwrap().kind(), "British female");
    }
}
