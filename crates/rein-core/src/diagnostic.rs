//! Source spans and the diagnostics that point at them.

use serde::Serialize;

/// Byte range in the source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn to(self, other: Span) -> Span {
        Span::new(self.start, other.end)
    }

    pub fn contains(self, offset: usize) -> bool {
        self.start <= offset && offset <= self.end
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// The `code` of a deprecation warning. The language server shows it and links it to the docs.
pub const DEPRECATED_CODE: &str = "deprecated-reference";

/// The `code` of each diagnostic about a `?? value` fallback after an `await`.
pub const FALLBACK_CODE: &str = "fallback";

/// Every message about a `?? value` fallback, in one place. Each one has the code [`FALLBACK_CODE`].
pub enum FallbackError<'a> {
    /// The value after `??` is not a literal a fallback takes.
    Literal,
    /// Fallback text holds `${}` names.
    Names,
    /// The value is of another kind than the answer, such as a tag for a `boolean`. Holds what the answer takes.
    Kind(&'a str),
    /// A struct fallback gives one field twice.
    Repeated(&'a str),
    /// The checker found that the value does not fit the answer `name`, with the reason.
    DoesNotFit { name: &'a str, reason: &'a str },
    /// The warning that the run does not apply a fallback yet.
    NotApplied,
}

impl FallbackError<'_> {
    pub fn at(&self, span: Span) -> Diagnostic {
        let message = match self {
            Self::Literal => "a fallback after `??` is `true`, `false`, a tag such as `\"skipped\"`, fixed text in backticks, or a struct such as `{ done: false }`".to_string(),
            Self::Names => "a fallback takes fixed text only: `${...}` names are not allowed in it yet".to_string(),
            Self::Kind(what) => format!("this answer takes {what} after `??`"),
            Self::Repeated(field) => format!("field `{field}` is given twice in the fallback"),
            Self::DoesNotFit { name, reason } => format!("the fallback does not fit `{name}`: {reason}"),
            Self::NotApplied => "`??` is checked but not applied at run time yet: a failed or timed-out call still fails the run".to_string(),
        };
        let severity = if matches!(self, Self::NotApplied) { Severity::Warning } else { Severity::Error };
        Diagnostic { severity, span, message, code: Some(FALLBACK_CODE) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub span: Span,
    pub message: String,
    /// A short name for the kind of diagnostic, such as [`DEPRECATED_CODE`]. `None` for most diagnostics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
}

impl Diagnostic {
    pub fn error(span: Span, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, span, message: message.into(), code: None }
    }

    pub fn warning(span: Span, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, span, message: message.into(), code: None }
    }

    /// A warning that a form is deprecated. It has the code [`DEPRECATED_CODE`].
    pub fn deprecated(span: Span, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, span, message: message.into(), code: Some(DEPRECATED_CODE) }
    }

    /// True for a deprecation warning, see [`Diagnostic::deprecated`].
    pub fn is_deprecated(&self) -> bool {
        self.code == Some(DEPRECATED_CODE)
    }
}

/// 0-based line and column (column in chars) for an offset; used by the CLI.
pub fn line_col(src: &str, offset: usize) -> (usize, usize) {
    let before = &src[..offset.min(src.len())];
    let line = before.matches('\n').count();
    let col = before.rsplit('\n').next().unwrap_or("").chars().count();
    (line, col)
}
