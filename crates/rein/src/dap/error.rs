//! The errors of the debug adapter that reach the client. Each one is built as a variant here, and `Display` gives the text the user reads. The two failure shapes, an unreadable message and a refused breakpoint, are defined in the spec: `language/spec/editor-tools.md`, section "Debug adapter", in rein-lang/rein-lang.com.

use std::io;
use std::path::PathBuf;

/// An error of the debug adapter. The adapter refuses the message or the breakpoint that caused it.
#[derive(Debug)]
pub enum DapError {
    /// The stream itself failed.
    Io(io::Error),
    /// A header block with no `Content-Length` header.
    NoLength,
    /// A `Content-Length` value that is not a number. The value is as the client wrote it.
    BadLength(String),
    /// A header line that is not UTF-8 text.
    NotUtf8,
    /// A message body that is not JSON.
    NotJson(serde_json::Error),
    /// A breakpoint file that cannot be read: `cause` says why.
    Unreadable { path: PathBuf, cause: io::Error },
    /// A breakpoint file with a syntax error at `line`, which is `message`.
    Syntax {
        path: PathBuf,
        line: usize,
        message: String,
    },
    /// The loader does not load the breakpoint file at this path as a part of its program.
    NotInProgram(PathBuf),
    /// The program cannot stop on the line of the breakpoint.
    NeverStops,
}

impl std::fmt::Display for DapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::NoLength => f.write_str("rein dap cannot read a message from the editor: it has no `Content-Length` header; restart the debug session"),
            Self::BadLength(value) => write!(f, "rein dap cannot read a message from the editor: `Content-Length` is `{value}`, not a number; restart the debug session"),
            Self::NotUtf8 => f.write_str("rein dap cannot read a message from the editor: a header is not UTF-8 text; restart the debug session"),
            Self::NotJson(e) => write!(f, "rein dap cannot read a message from the editor: its body is not JSON ({e}); restart the debug session"),
            Self::Unreadable { path, cause } => write!(f, "cannot read {}: {cause}", path.display()),
            Self::Syntax { path, line, message } => write!(f, "{}:{line}: {message}; fix the syntax error, then set the breakpoint again", path.display()),
            Self::NotInProgram(path) => write!(f, "{} is not a function file of its program, so no run can stop in it", path.display()),
            Self::NeverStops => f.write_str("the program cannot stop on this line; set the breakpoint on a question, a request or a return"),
        }
    }
}
