//! The snake_case rule for the names a function declares: its parameter, the fields of its structs, its answers,
//! and its boolean consts. Paths are snake_case, so names are too, and an answer key such as `ci/fix.next_step` has one style.

use crate::ast::{walk_stmts, Function, Param, Stmt};
use crate::diagnostic::{Diagnostic, NAMING_CODE};

/// A warning for each declared name that holds an uppercase letter, with the snake_case name to use.
pub fn camel_case_names(f: &Function) -> Vec<Diagnostic> {
    let mut names = Vec::new();
    for p in &f.params {
        if let Param::Scalar(input) = p {
            names.push(&input.name);
        }
    }
    for s in &f.structs {
        names.extend(s.fields.iter().map(|field| &field.name));
    }
    walk_stmts(&f.body, &mut |s| {
        match s {
            Stmt::Request { response, .. } => names.push(&response.name),
            Stmt::Const { value, .. } => names.push(&value.name),
            _ => {}
        }
    });
    names
        .into_iter()
        .filter(|n| n.value.chars().any(|c| c.is_ascii_uppercase()))
        .map(|n| {
            let msg = format!("`{}` is camelCase; names are snake_case: write `{}`", n.value, snake_case(&n.value));
            Diagnostic::warning(NAMING_CODE, n.span, msg)
        })
        .collect()
}

/// `true` and `false` are the `boolean` literals of an argument, never names.
pub fn is_boolean_literal(name: &str) -> bool {
    matches!(name, "true" | "false")
}

/// A boolean literal given as the name of a parameter, field or answer. The checker and rename both report it.
pub struct BooleanLiteralName<'a>(pub &'a str);

impl std::fmt::Display for BooleanLiteralName<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}` is a boolean literal; pick another name", self.0)
    }
}

/// `isWorkInProgress` becomes `is_work_in_progress`; a run of capitals stays one word: `prURL` becomes `pr_url`.
pub fn snake_case(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let prev_lower = i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            let prev_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            if i > 0 && !out.ends_with('_') && (prev_lower || (prev_upper && next_lower)) {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
#[path = "naming_tests.rs"]
mod tests;
