//! The errors of the debug adapter that reach the client. Each one is built as a variant here, and `Display` gives the text the user reads. The two failure shapes, an unreadable message and a refused breakpoint, are defined in the spec: `language/spec/editor-tools.md`, section "Debug adapter", in rein-lang/rein-lang.com.

use std::io;
use std::num::ParseIntError;
use std::path::PathBuf;

use crate::scopes::ReadFailure;

/// An error of the debug adapter. The adapter refuses the message or the breakpoint that caused it.
#[derive(Debug)]
pub enum DapError {
    /// The stream itself failed.
    Io(io::Error),
    /// A header block with no `Content-Length` header.
    NoLength,
    /// A `Content-Length` value that is not a number. The value is as the client wrote it; `cause` says why.
    BadLength(String, ParseIntError),
    /// A message body that is not JSON.
    NotJson(serde_json::Error),
    /// A file or folder that cannot be read.
    Unreadable(ReadFailure),
    /// A breakpoint file with a syntax error at `line`, which is `message`.
    Syntax {
        path: PathBuf,
        line: usize,
        message: String,
    },
    /// The launched program does not load the breakpoint file as one of its function files.
    NotInProgram(PathBuf),
    /// The program cannot stop on the line of the breakpoint.
    NeverStops,
    /// The program stops on this line only at a return the walk reports at another line. The number is that line.
    ReportedAt(usize),
    /// A file that changed after the program was launched. The path is the file.
    Changed(PathBuf),
    /// An error of the step engine, which stops the walk. The text is the message.
    Step(String),
    /// A `launch` without `program`.
    NoProgram,
    /// A program that `rein` cannot locate. The text is the reason.
    Locate(String),
    /// A `rein/answer` without `key`.
    NoKey,
    /// A `rein/answer` for a question that no walk waits for. The text is the key the client sent.
    NoQuestion(String),
    /// An answer that the step engine or the input format refuses. The text is the reason.
    Refused(String),
    /// A `setBreakpoints` without `source.path`.
    NoPath,
    /// An `evaluate` request, which the adapter does not support.
    NotSupported,
    /// A request the adapter does not know. The text is its command.
    Unsupported(String),
}

impl std::fmt::Display for DapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::NoLength => f.write_str("rein dap cannot read a message from the editor: it has no `Content-Length` header; the message is skipped; if the debugger does not respond, start the debug session again"),
            Self::BadLength(value, cause) => write!(f, "rein dap cannot read a message from the editor: `Content-Length` is `{value}` ({cause}); the message is skipped; if the debugger does not respond, start the debug session again"),
            Self::NotJson(e) => write!(f, "rein dap cannot read a message from the editor: its body is not JSON ({e}); the message is skipped; if the debugger does not respond, start the debug session again"),
            Self::Unreadable(failure) => write!(f, "{failure}"),
            Self::Syntax { path, line, message } => write!(f, "{}:{line}: {message}; fix the syntax error, then set the breakpoint again", path.display()),
            Self::NotInProgram(path) => write!(f, "{} is not a function file of the program, so the program cannot stop in it", path.display()),
            Self::NeverStops => f.write_str("the program cannot stop on this line; set the breakpoint on a question, a request or a return"),
            Self::ReportedAt(line) => write!(f, "the debugger reports this return at line {line}, the first return with the same result; set the breakpoint there"),
            Self::Changed(path) => write!(f, "{} changed after launch; start the debug session again", path.display()),
            Self::Step(message) => f.write_str(message),
            Self::NoProgram => f.write_str("launch needs `program`"),
            Self::Locate(reason) | Self::Refused(reason) => f.write_str(reason),
            Self::NoKey => f.write_str("rein/answer needs `key`"),
            Self::NoQuestion(key) => write!(f, "no question is waiting for `{key}`"),
            Self::NoPath => f.write_str("setBreakpoints needs `source.path`"),
            Self::NotSupported => f.write_str("evaluate is not supported"),
            Self::Unsupported(command) => write!(f, "unsupported request `{command}`"),
        }
    }
}
