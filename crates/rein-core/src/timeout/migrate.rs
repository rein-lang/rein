//! `rein migrate timeouts`: adds `@timeout(0)` above the `export default function` of a program that has no
//! `@timeout`. `0` is no limit, so the program keeps the behavior it had before budgets existed.

use crate::parser::parse;

/// The file text with `@timeout(0)` on its own line above `export`, indented as the `export` line is. A file that
/// has a `@timeout`, a parse error, or no function gives its text back unchanged, so a second run changes nothing.
pub fn add_timeout_zero(text: &str) -> String {
    let (f, diags) = parse(text);
    if !diags.is_empty() || f.name.is_none() || f.timeout.is_some() {
        return text.to_string();
    }
    let start = text[..f.span.start].rfind('\n').map_or(0, |i| i + 1);
    let indent: String = text[start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let mut out = text.to_string();
    out.insert_str(start, &format!("{indent}@timeout(0)\n"));
    out
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
mod tests;
