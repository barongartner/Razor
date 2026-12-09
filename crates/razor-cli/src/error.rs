//! Errors every command can end with. Each maps to an `error` event kind and an exit code.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum CliError {
    /// Bad command line. Exit 2.
    Usage(String),
    Io(String),
    /// The project or job file didn't load or doesn't make sense.
    Project(String),
    /// No usable GPU, device creation failed, or the GPU reported an error.
    Gpu(String),
    /// The frame needs something the renderer can't draw yet.
    Unsupported(Vec<String>),
    /// Media files the job needs aren't on the helper (after remapping).
    MissingMedia(Vec<String>),
    /// The command is wired up but the crate that does the work isn't linked into this build
    /// yet (see `integrate.rs`). Exit 3.
    NotLinked { krate: &'static str, what: String },
    /// Rendering, mixing or encoding failed.
    Export(String),
    /// The export was written but failed verification (frames don't match the renderer, wrong
    /// length, missing streams). The file stays on the helper.
    Verify(Vec<String>),
    Internal(String),
}

impl CliError {
    pub fn kind(&self) -> &'static str {
        match self {
            CliError::Usage(_) => "usage",
            CliError::Io(_) => "io",
            CliError::Project(_) => "project",
            CliError::Gpu(_) => "gpu",
            CliError::Unsupported(_) => "unsupported",
            CliError::MissingMedia(_) => "missing_media",
            CliError::NotLinked { .. } => "not_linked",
            CliError::Export(_) => "export",
            CliError::Verify(_) => "verify",
            CliError::Internal(_) => "internal",
        }
    }
    pub fn exit_code(&self) -> i32 {
        match self {
            CliError::Usage(_) => 2,
            CliError::NotLinked { .. } => 3,
            _ => 1,
        }
    }
    pub fn io(context: impl fmt::Display, e: std::io::Error) -> CliError {
        CliError::Io(format!("{context}: {e}"))
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Usage(s) | CliError::Io(s) | CliError::Project(s) | CliError::Gpu(s) | CliError::Export(s) | CliError::Internal(s) => {
                f.write_str(s)
            }
            CliError::Unsupported(v) => write!(f, "the renderer can't draw this yet: {}", v.join("; ")),
            CliError::Verify(v) => write!(f, "export written but failed verification: {}", v.join("; ")),
            CliError::MissingMedia(v) => write!(f, "missing on the helper: {}", v.join(", ")),
            CliError::NotLinked { krate, what } => write!(f, "{what} needs {krate}, which isn't linked into this build yet"),
        }
    }
}

impl std::error::Error for CliError {}

pub type CliResult<T> = Result<T, CliError>;
