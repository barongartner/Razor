//! Typed ids. Every id in a project comes from `Project::alloc`, so ids never repeat across
//! kinds and stay stable through save, load and undo.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! ids {
    ($($name:ident => $prefix:literal),* $(,)?) => {$(
        #[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);
        impl From<u64> for $name {
            fn from(v: u64) -> Self { $name(v) }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }
        impl std::str::FromStr for $name {
            type Err = ();
            fn from_str(s: &str) -> Result<Self, ()> {
                s.strip_prefix($prefix).unwrap_or(s).parse::<u64>().map($name).map_err(|_| ())
            }
        }
    )*};
}

ids! {
    MediaId => "m",
    BinId => "b",
    SequenceId => "s",
    TrackId => "t",
    ItemId => "c",
    EffectId => "e",
    MarkerId => "k",
    TransitionId => "x",
    LinkId => "l",
    GroupId => "g",
    MulticamId => "mc",
    CaptionTrackId => "ct",
    CueId => "q",
    SubclipId => "sc",
    TakeId => "tk",
    KeywordRangeId => "kr",
    RatedRangeId => "rr",
    PresetId => "fp",
    FolderId => "tf",
    BinItemId => "bi",
}
