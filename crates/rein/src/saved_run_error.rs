//! The errors of the saved runs: a run file that cannot be read, removed or parsed, the folder that keeps the runs, and
//! a `--limit` value. Each error is built as a variant here. `Display` gives the message the user reads.

use std::fmt;
use std::io::{self, ErrorKind};

/// An error of a saved run, of the folder that keeps the saved runs, or of a `--limit` value.
#[derive(Debug)]
pub enum SavedRunError {
    /// No saved run has this id. The run may have been stopped, or never started.
    Unknown(String),
    /// The run file of run `run` cannot be read: `cause` says why.
    Unreadable { run: String, cause: String },
    /// The file of run `run` can not be parsed; it may be damaged or from another rein version: `cause` says why.
    Corrupt { run: String, cause: String },
    /// The run file of run `run` cannot be removed: `cause` says why.
    Unremovable { run: String, cause: String },
    /// The run id has a character that a run file name cannot hold.
    InvalidId(String),
    /// The saved runs have no folder. The message says how to set one.
    NoStore(String),
    /// The folder `folder` of the saved runs cannot be read: `cause` says why.
    Store { folder: String, cause: String },
    /// A `--limit` value that is not a whole number, 0 or more.
    LimitNotWhole,
    /// A `--limit` value above the largest usize.
    LimitTooBig,
}

impl SavedRunError {
    /// The error of an io error on the run file of run `run`. A missing file is `Unknown`. Any other error is the
    /// variant that `other` builds from the run and the error text.
    pub fn from_run_file(run: &str, error: io::Error, other: impl FnOnce(String, String) -> Self) -> Self {
        match error.kind() {
            ErrorKind::NotFound => Self::Unknown(run.to_string()),
            _ => other(run.to_string(), error.to_string()),
        }
    }
}

impl fmt::Display for SavedRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(run) => write!(
                f,
                "unknown run `{run}`; rein_list or `rein runs` shows the newest saved runs, and a higher limit (`rein runs --limit N`) shows older ones"
            ),
            Self::Unreadable { run, cause } => write!(f, "cannot read run `{run}`: {cause}"),
            Self::Corrupt { run, cause } => {
                write!(
                    f,
                    "cannot read the saved file of run `{run}` ({cause}); it may be damaged or from another rein version; `rein stop {run}` deletes the run and its answers for good"
                )
            }
            Self::Unremovable { run, cause } => write!(f, "cannot remove run `{run}`: {cause}"),
            Self::InvalidId(run) => write!(f, "invalid run id `{run}`"),
            Self::NoStore(message) => f.write_str(message),
            Self::Store { folder, cause } => write!(f, "cannot read the saved runs in `{folder}`: {cause}"),
            Self::LimitNotWhole => f.write_str("must be a whole number, 0 or more"),
            Self::LimitTooBig => write!(f, "must be {} or less", usize::MAX),
        }
    }
}

impl std::error::Error for SavedRunError {}

impl From<SavedRunError> for String {
    fn from(error: SavedRunError) -> String {
        error.to_string()
    }
}
