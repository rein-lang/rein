//! Time budgets: `@timeout("10m")` on a function, `request(..., { timeout: "3m" })`, and the `--timeout` flag.
//! All three read a budget with [`parse`], in the `humantime` convention: `30s`, `10m`, `1h30m`, `2d`, `1w`.

use std::time::Duration;

/// The units a budget may use. Every error that refuses a budget lists them.
pub const UNITS: &str = "s, m (or min), h, d, w";

/// Reads a budget as written. `0` (a number or the string `"0"`) is no limit, so it gives `Ok(None)`.
/// `text` is the number or string the program or flag gives, without its quotes.
pub fn parse(text: &str) -> Result<Option<Duration>, String> {
    if text == "0" {
        return Ok(None);
    }
    let refuse = |why: &str| {
        format!("{why}; a budget is a string such as \"30s\", \"10m\", \"1h30m\", \"2d\" or \"1w\", or 0 for no limit. Units: {UNITS}")
    };
    if text.starts_with('-') {
        return Err(refuse(&format!("`{text}` is negative")));
    }
    let duration = humantime::parse_duration(text).map_err(|_| refuse(&format!("`{text}` is not a budget")))?;
    if duration.is_zero() {
        return Err(refuse("`0s` is not a budget; write 0 for no limit"));
    }
    Ok(Some(duration))
}

/// The budget in milliseconds, as the run clock keeps it. `None` is no limit.
pub fn millis(budget: Option<Duration>) -> Option<u64> {
    budget.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
#[path = "duration_tests.rs"]
mod tests;
