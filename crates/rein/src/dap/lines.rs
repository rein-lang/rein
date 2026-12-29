//! Source lines of the walk's nodes. The step engine reports a node by function and name, not by line, so the
//! line is read from the source here: where a question is first tested, where a request is made, where a return
//! gives its text, and where a function hands off. Each falls back to the function's first line when no
//! statement matches. A hand-off that no return names falls back to the first `return <callback>;`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rein_core::ast::{walk_stmts, walk_vars, Awaited, Binding, Expr, Piece, ReturnValue, Stmt};
use rein_core::diagnostic::{line_col, Severity};
use rein_core::project::{Project, SourceFile};

use super::error::DapError;
use crate::scopes::{self, ReadFailure};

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

/// The line of the first `return <callback>;` of `sf`. A callback has no static target, so no return names its
/// callee. The walk reports each such hand-off here. The function's header when there is none.
fn callback_line(sf: &SourceFile) -> usize {
    first(sf, |s| match s {
        Stmt::Return(r) if matches!(r.value, ReturnValue::Callback(_)) => Some(r.span.start),
        _ => None,
    })
    .map_or_else(|| header(sf), |offset| line_of(sf, offset))
}

/// The line in `caller` of the return or request that hands off to `callee`, a project path. When none names it,
/// the line of [`callback_line`].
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
    passed.map_or_else(|| callback_line(sf), |offset| line_of(sf, offset))
}

/// The path with symlinks resolved, or as given when it does not exist. Breakpoints match on this form.
pub fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The function file at `file`, a canonical path, in `project`, with its project path (`@program/path` in a linked
/// program).
fn find_file<'a>(project: &'a Project, file: &Path) -> Option<(String, &'a SourceFile)> {
    project
        .all_functions()
        .find(|(_, sf)| canonical(&sf.path) == file)
}

/// Every line of the file at `path` where a walk can stop, each with the line that the walk reports there. A stop is
/// where each input that is asked is first tested, and each request, return and hand-off. The file is checked in
/// `launched`, the program the session runs, which must hold the text the file has now. Without one, it is checked
/// in its flow, or in its own folder when the flow does not load it. An imported parameter struct resolves. `Err`
/// says why no run can stop in the file.
pub fn stoppable(
    path: &Path,
    launched: Option<&Project>,
) -> Result<BTreeMap<usize, usize>, DapError> {
    let unreadable = |source| {
        DapError::Unreadable(ReadFailure {
            path: path.to_path_buf(),
            source,
        })
    };
    let text = fs::read_to_string(path).map_err(unreadable)?;
    let file = fs::canonicalize(path).map_err(unreadable)?;
    if let Some(project) = launched {
        if let Some((_, sf)) = find_file(project, &file) {
            if sf.text != text {
                return Err(DapError::Changed(path.to_path_buf()));
            }
        }
        return check(project, path, &file);
    }
    if let Ok(flow) = scopes::load_linked(&Project::find_root(&file)) {
        if find_file(&flow, &file).is_some() {
            return check(&flow, path, &file);
        }
    }
    let folder = file.parent().unwrap_or(&file);
    let own = scopes::load_linked(folder).map_err(DapError::Unreadable)?;
    check(&own, path, &file)
}

/// The line that the walk reports for the return `value` of `name`, a function in `sf`. Each kind of return asks the
/// same function that the walk asks.
fn reported(project: &Project, name: &str, sf: &SourceFile, value: &ReturnValue) -> usize {
    let key = match value {
        ReturnValue::Text(t) => return done(project, name, &t.value),
        ReturnValue::Template(lit) => {
            let literal: Vec<&str> = lit
                .pieces
                .iter()
                .filter_map(|p| match p {
                    Piece::Text(t) => Some(t.as_str()),
                    Piece::Name(_) => None,
                })
                .collect();
            return done(project, name, &literal.join("\n"));
        }
        ReturnValue::Callback(_) => return callback_line(sf),
        ReturnValue::Ref(target) => target.value.as_str(),
        ReturnValue::Call(call) => call.callee.key(),
    };
    let bindings = project.bindings(name);
    match bindings.get(key) {
        Some(Binding::Function(callee)) => handoff(project, name, callee),
        _ => done(project, name, ""),
    }
}

/// Records that the walk stops at `line` and reports it at `reported`. A line that the walk reports at itself keeps
/// that answer, when another statement on the same line reports elsewhere.
fn record(stops: &mut BTreeMap<usize, usize>, line: usize, reported: usize) {
    if reported == line || !stops.contains_key(&line) {
        stops.insert(line, reported);
    }
}

/// Whether the walk stops at `line`: `Ok` when it stops there or reports there. Else the reason, from `stops`, the
/// map that [`stoppable`] gives.
pub fn stop_at(stops: &BTreeMap<usize, usize>, line: usize) -> Result<(), DapError> {
    if stops.values().any(|&reported| reported == line) {
        return Ok(());
    }
    match stops.get(&line) {
        Some(&reported) => Err(DapError::ReportedAt(reported)),
        None => Err(DapError::NeverStops),
    }
}

/// The stops of the file `file` in `project`, as [`stoppable`] gives them.
fn check(project: &Project, path: &Path, file: &Path) -> Result<BTreeMap<usize, usize>, DapError> {
    let (name, sf) =
        find_file(project, file).ok_or_else(|| DapError::NotInProgram(path.to_path_buf()))?;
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
    let mut stops = BTreeMap::new();
    for input in sf.function.inputs.iter().filter(|i| !i.ty.is_passed()) {
        let line = question(sf, &input.name.value);
        record(&mut stops, line, line);
    }
    walk_stmts(&sf.function.body, &mut |s| {
        let (line, at) = match s {
            Stmt::Request { response, .. } => {
                let line = request(sf, &response.name.value);
                (line, line)
            }
            Stmt::Return(r) => (
                line_of(sf, r.span.start),
                reported(project, &name, sf, &r.value),
            ),
            _ => return,
        };
        record(&mut stops, line, at);
    });
    Ok(stops)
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
