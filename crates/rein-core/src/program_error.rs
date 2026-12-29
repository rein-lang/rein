//! The errors of a whole program that only `rein check` and the editor report. No other command stops on them.
//! `Display` gives the message the user reads, and `code` a short name that does not change with the text.

use crate::diagnostic::{Diagnostic, Span};

/// An error that belongs to the program, not to one function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramError {
    /// The program has `count` branches of logic, which is more than `limit`.
    BranchLimit { count: usize, limit: usize },
    /// The `entry` in `rein.json` names the function `entry`, and the program has no file for it.
    MissingEntry { entry: String },
}

impl ProgramError {
    /// The `code` of the diagnostic for this error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::BranchLimit { .. } => "branch-limit",
            Self::MissingEntry { .. } => "missing-entry",
        }
    }

    /// This error as a diagnostic at `span`.
    pub fn at(&self, span: Span) -> Diagnostic {
        Diagnostic { code: Some(self.code()), ..Diagnostic::error(span, self.to_string()) }
    }
}

impl std::fmt::Display for ProgramError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BranchLimit { count, limit } => write!(
                f,
                "the program has {count} branches of logic; the limit is {limit}. \
                 Each `if` and each `case` body counts as one, over all files of the program. \
                 It has more than one responsibility. Move part of it into its own program and call it"
            ),
            Self::MissingEntry { entry } => write!(
                f,
                "`entry` in {} names `{entry}.rein`, but the program has no such file. \
                 Set `entry` to the path of a file in the program, such as `main.rein`",
                crate::flows::MANIFEST
            ),
        }
    }
}
