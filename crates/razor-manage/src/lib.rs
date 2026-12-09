//! Media management: Premiere's Project Manager and Resolve's media management for Razor.
//!
//! - **Collect files and copy** (`consolidate` with `Options::collect`): the project plus every
//!   file it uses copied into one folder, paths rewritten, proxies and analysis optional, with a
//!   size estimate first, progress, cancel and a report.
//! - **Consolidate and trim** (`consolidate` with `Options::consolidate`): only the used ranges
//!   of each file plus handles, stream copied on keyframes or trimmed exactly to an intermediate
//!   on the render helper, with every clip's source range rewritten and frames compared before
//!   and after.
//! - **Unused, duplicate and missing media** (`relink`): unused media removal and duplicate
//!   merging are razor-core ops (`Project::remove_unused_media`, `Project::merge_media`); this
//!   crate finds duplicates on disk, finds missing files, and batch relinks by searching folders.
//! - **Archive** (`archive`): a consolidated or collected project as one .zip or a folder
//!   bundle, and restore from either.
//! - **Space** (`space`): what media, proxies and caches take, and a safe clean that only
//!   deletes Razor's own regenerable cache files.
//!
//! Originals are never moved, changed or deleted: sources are opened read-only, copies never
//! overwrite, and deletes only happen inside Razor's cache folders.
//!
//! Heavy work (transcodes) runs on the render helper through `helper`; stream copies, probes
//! and the small frame decodes for checking run here (they're disk-bound and light).

pub mod archive;
pub mod consolidate;
pub mod ctl;
pub mod ff;
pub mod fsops;
pub mod helper;
pub mod paths;
pub mod ranges;
pub mod relink;
pub mod space;
pub mod zip;

pub use consolidate::{Action, Intermediate, Options, Plan, Report, Scope, TrimMode};
pub use ctl::{Cancel, Ctl, ManageError, Progress, Result, Stage};
pub use ff::Tools;
pub use helper::Helper;
