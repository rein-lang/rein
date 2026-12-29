//! The errors of a type import that names another program, such as `review-handler/gone.schema`, and of the
//! program it names. Each error is built as a variant here. `Display` gives the message the user reads.

/// An error in a type import, or in the program that the import names.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportTypeError {
    /// A path that names a type file of a program, but not a valid one.
    NotTypePath(String),
    /// The program has no type file at `path`.
    MissingType { program: String, path: String },
    /// The type that program `program` names has the error `reason`.
    InProgram { program: String, reason: String },
    /// The schema file that program `program` names does not load: `reason` says why.
    SchemaLoad { program: String, reason: String },
    /// The package does not declare program `program` in its `dependencies`.
    NotDependency { program: String, package: String },
    /// No linked program has this name. The `rein list` hint gives the next step.
    NotLinked(String),
    /// The program `program` is linked with an error, which is `reason`. The reason does not name the program.
    LinkFailed { program: String, reason: String },
    /// The lookup of a program failed with `message`, which the lookup wrote and which names the program.
    Lookup(String),
    /// Function `from`, such as `@gone/main`, of program `program` has the error `reason`, which the program must fix.
    BrokenProgram { program: String, from: String, reason: String },
    /// Function `from` hands off to the program function `target`, which has the error `reason`.
    HandOff { from: String, target: String, reason: String },
    /// Function `from` imports the type at `path` from another program, which has the error `reason`.
    ImportedType { from: String, path: String, reason: String },
}

impl std::fmt::Display for ImportTypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotTypePath(path) => write!(
                f,
                "`\"{path}\"` is not a type path: a program is named like `\"review-handler\"`, and each folder \
                 and file name after it uses letters, digits and `_` only, such as `\"review-handler/findings.schema\"`"
            ),
            Self::MissingType { program, path } => write!(
                f,
                "program `{program}` has no type `{path}`; check the name, or install a version of `{program}` that has it"
            ),
            Self::InProgram { program, reason } | Self::SchemaLoad { program, reason } => {
                write!(f, "program `{program}`: {reason}")
            }
            Self::NotDependency { program, package } => write!(
                f,
                "program `{program}` is not a dependency of `{package}`; add it to `dependencies` in package.json, \
                 such as with `pnpm add {program}`"
            ),
            Self::NotLinked(program) => write!(f, "cannot find program `{program}`; run `rein list` to list programs"),
            Self::LinkFailed { program, reason } => write!(f, "program `{program}`: {reason}"),
            Self::Lookup(message) => f.write_str(message),
            Self::BrokenProgram { program, from, reason } => write!(
                f,
                "program `{program}` has an error in `{from}`: {reason}; \
                 fix it in that program, or install a version of `{program}` that has the fix"
            ),
            Self::HandOff { from, target, reason } => write!(f, "`{from}` hands off to `@{target}`: {reason}"),
            Self::ImportedType { from, path, reason } => write!(f, "`{from}` imports `{path}`: {reason}"),
        }
    }
}

#[cfg(test)]
#[path = "import_error_tests.rs"]
mod tests;
