//! Source lines of the walk's nodes. The step engine reports a node by function and name, not by line, so the
//! line is read from the source here: where a question is first tested, where a request is made, where a return
//! gives its text, and where a function hands off. Each falls back to the function's first line when no
//! statement matches.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use rein_core::ast::{walk_stmts, walk_vars, Awaited, Binding, Expr, Piece, ReturnValue, Stmt};
use rein_core::diagnostic::{line_col, Severity};
use rein_core::project::{Project, SourceFile};

use super::error::DapError;
use crate::scopes;

/// The 1-based line of a byte offset in `sf`.
fn line_of(sf: &SourceFile, offset: usize) -> usize {
    line_col(&sf.text, offset).0 + 1
}

/// The line of the function's header.
fn header(sf: &SourceFile) -> usize {
    line_of(sf, sf.function.span.start)
}

/// The byte offset of the first statement, in source order, that `pick` accepts.
fn first(sf: &SourceFile, pick: impl Fn(&Stmt) -> Option<usize>) -> Option<usize> {
    let mut found = None;
    walk_stmts(&sf.function.body, &mut |s| {
        if found.is_none() {
            found = pick(s);
        }
    });
    found
}

/// The line where parameter `name` is first tested: an `if` on it or a `switch` over it. Else the parameter's line.
pub fn question(sf: &SourceFile, name: &str) -> usize {
    let tested = first(sf, |s| match s {
        Stmt::If { cond, span, .. } if mentions(cond, name) => Some(span.start),
        Stmt::Switch { subject, span, .. } if subject.value == name => Some(span.start),
        _ => None,
    });
    match (tested, sf.function.input(name)) {
        (Some(offset), _) => line_of(sf, offset),
        (None, Some(input)) => line_of(sf, input.name.span.start),
        (None, None) => header(sf),
    }
}

/// The line of the `await request(...)` that asks for answer `name`.
pub fn request(sf: &SourceFile, name: &str) -> usize {
    let asked = first(sf, |s| match s {
        Stmt::Request { response, span, .. } if response.name.value == name => Some(span.start),
        _ => None,
    });
    asked.map_or_else(|| header(sf), |offset| line_of(sf, offset))
}

/// The line of the return that gives `instruction`. A return gives the text when its literal parts all appear in
/// it, so a template with `${...}` parts still matches. When none does, the first return that gives any text
/// counts. A hand-off gives no text.
// ponytail: the walk does not say which return fired. Two returns with the same literal parts resolve to the first.
pub fn done(project: &Project, caller: &str, instruction: &str) -> usize {
    let Some(sf) = project.get(caller) else {
        return 1;
    };
    let bindings = project.bindings(caller);
    let mut matched = None;
    let mut any = None;
    walk_stmts(&sf.function.body, &mut |s| {
        let Stmt::Return(r) = s else { return };
        let offset = r.span.start;
        match &r.value {
            ReturnValue::Text(t) if t.value == instruction => {
                matched.get_or_insert(offset);
            }
            ReturnValue::Template(lit) => {
                any.get_or_insert(offset);
                if lit
                    .pieces
                    .iter()
                    .all(|p| matches!(p, Piece::Name(_)) || literal_in(p, instruction))
                {
                    matched.get_or_insert(offset);
                }
            }
            ReturnValue::Call(call)
                if !matches!(bindings.get(call.callee.key()), Some(Binding::Function(_))) =>
            {
                any.get_or_insert(offset);
            }
            _ => {}
        }
    });
    matched
        .or(any)
        .map_or_else(|| header(sf), |offset| line_of(sf, offset))
}

/// Whether a literal part of a template appears in `text`. Blank parts always do.
fn literal_in(piece: &Piece, text: &str) -> bool {
    match piece {
        Piece::Text(t) => t.trim().is_empty() || text.contains(t.trim()),
        Piece::Name(_) => true,
    }
}

/// The line in `caller` of the return that hands off to `callee`, a project path.
pub fn handoff(project: &Project, caller: &str, callee: &str) -> usize {
    let Some(sf) = project.get(caller) else {
        return 1;
    };
    let bindings = project.bindings(caller);
    let passed = first(sf, |s| {
        let (value, at) = match s {
            Stmt::Return(r) => (&r.value, r.span.start),
            Stmt::Request { awaited: Awaited::Call(value), span, .. } => (value, span.start),
            _ => return None,
        };
        let key = match value {
            ReturnValue::Ref(target) => target.value.as_str(),
            ReturnValue::Call(call) => call.callee.key(),
            _ => return None,
        };
        match bindings.get(key) {
            Some(Binding::Function(path)) if path == callee => Some(at),
            _ => None,
        }
    });
    passed.map_or_else(|| header(sf), |offset| line_of(sf, offset))
}

/// Every line of the file at `path` where a walk can stop: where each input that is asked is first tested, and each
/// request and return. The file is checked within its whole program, so an imported parameter struct resolves. `Err`
/// says why no run can stop in the file.
pub fn stoppable(path: &Path) -> Result<BTreeSet<usize>, DapError> {
    let unreadable = |cause: io::Error| DapError::Unreadable {
        path: path.to_path_buf(),
        cause,
    };
    fs::read_to_string(path).map_err(unreadable)?;
    let file = std::path::absolute(path).map_err(unreadable)?;
    let project = scopes::load_linked(&Project::find_root(&file)).map_err(unreadable)?;
    let sf = project
        .name_for(&file)
        .and_then(|name| project.get(&name))
        .ok_or_else(|| DapError::NotInProgram(path.to_path_buf()))?;
    if let Some(d) = sf
        .parse_diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
    {
        return Err(DapError::Syntax {
            path: path.to_path_buf(),
            line: line_of(sf, d.span.start),
            message: d.message.clone(),
        });
    }
    let mut lines = BTreeSet::new();
    for input in sf.function.inputs.iter().filter(|i| !i.ty.is_passed()) {
        lines.insert(question(sf, &input.name.value));
    }
    walk_stmts(&sf.function.body, &mut |s| {
        let span = match s {
            Stmt::Request { span, .. } => span,
            Stmt::Return(r) => &r.span,
            _ => return,
        };
        lines.insert(line_of(sf, span.start));
    });
    Ok(lines)
}

/// Whether a condition tests the parameter `name`.
fn mentions(cond: &Expr, name: &str) -> bool {
    let mut hit = false;
    walk_vars(cond, &mut |v| hit |= v.value == name);
    hit
}

#[cfg(test)]
#[path = "lines_tests.rs"]
mod tests;
