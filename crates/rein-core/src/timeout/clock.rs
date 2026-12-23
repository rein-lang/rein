//! The wall clock of a run: when it started, its budget, and when each function and request budget began.
//!
//! Nothing here reads the clock or sleeps. The caller passes `now` in milliseconds since the Unix epoch, so a test
//! can pass any time. A deadline is fixed when its budget starts. No call moves one, so the run cannot extend it.
//!
//! The budgets are: the run (`started_at` plus the run limit), each function that a step enters (its `@timeout`,
//! starting at the first step that enters it), and each `request` that is waiting (its `timeout`, starting when the
//! request is first returned). The effective deadline is the earliest of them.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::duration;
use crate::project::Project;
use crate::step::{key_parts, owners, step, Answers, StepRequest, StepResponse, CALL, PROTOCOL_VERSION, TIMEOUT_REASON};

/// The clock of one run. The stateless `rein step` sends it back the way it sends `answers`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Clock {
    /// When the run started, in milliseconds since the Unix epoch. `None` for a run saved before clocks existed:
    /// such a run has no limit and never times out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// The run's budget in milliseconds, from `--timeout`, `REIN_TIMEOUT` or the `main` annotation. `None` is no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_ms: Option<u64>,
    /// When each function budget (`fn:<owner>`) and request budget (`req:<key>`) began, in milliseconds.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub starts: BTreeMap<String, u64>,
    /// The key the run waited on at the last reply. A stateless caller sends its answer for this key with the clock,
    /// so an answer that comes after the run budget passed is refused. `None` when the run waits on nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// The earliest budget that binds the step that asked `asked`, as (name, start, limit) in milliseconds. A late answer
    /// is refused for any of them: the run, the function or the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_budget: Option<(String, u64, u64)>,
}

impl Clock {
    /// A clock that starts at `now` with the run budget `limit_ms`.
    pub fn start(now: u64, limit_ms: Option<u64>) -> Clock {
        Clock { started_at: Some(now), limit_ms, ..Clock::default() }
    }

    /// The run's deadline in milliseconds since the epoch. `None` when the run has no limit or no start.
    pub fn run_deadline(&self) -> Option<u64> {
        Some(self.started_at? + self.limit_ms?)
    }
}

/// The run budget of a run that starts now: `flag` (from `--timeout`) first, then `env` (from `REIN_TIMEOUT`), then the
/// `@timeout` of the entry function. `None` is no limit. Each text is a budget as [`duration::parse`] reads it.
pub fn run_limit(project: &Project, entry: &str, flag: Option<&str>, env: Option<&str>) -> Result<Option<u64>, String> {
    let annotated = project.get(entry).and_then(|sf| sf.function.timeout.as_ref().map(|t| t.value.as_str()));
    let text = flag.or(env).or(annotated);
    match text {
        Some(text) => Ok(duration::millis(duration::parse(text)?)),
        None => Ok(None),
    }
}

/// Checks the budgets that bind `last`, the step the run returned for `req`, at time `now`. It starts each budget
/// that begins now, in `clock`. Returns the timeout step when a deadline has passed, else `None`.
///
/// A budget that passed inside an `await` with a `?? value` does not end the run: the value becomes the answer of that
/// `await`, in `req.answers`, and the run steps on. Then the new step is returned, and its budgets are checked too.
///
/// Only a step that waits for an answer can time out. `label` names the run in the message, such as `run pr-ab12`.
pub fn enforce(project: &Project, req: &mut StepRequest, last: &StepResponse, clock: &mut Clock, label: &str, now: u64) -> Option<StepResponse> {
    let mut caught: Option<StepResponse> = None;
    loop {
        let current = caught.as_ref().unwrap_or(last);
        let Some(key) = current.asked().map(str::to_string) else { return caught };
        let first = binding(project, &req.entry, &req.answers, current, clock, now).into_iter().min_by_key(|(_, s, l, _)| s + l);
        let Some((budget, start, limit, scope)) = first else { return caught };
        if now < start + limit {
            return caught;
        }
        let Some((call, value)) = fallback(project, &req.answers, &scope) else {
            return Some(timeout_step(key, &req.answers, budget, start, limit, now, label));
        };
        _ = req.answers.insert(call, value);
        caught = Some(step(project, req));
    }
}

/// The unanswered `await` around `scope` that has a `?? value`, innermost first, with that value. `scope` is where a
/// budget lives: a request key such as `main.b>fn.ok`, or a function owner such as `main.b>fn`, inside the call
/// `main.b`. The run budget has an empty scope, so no fallback catches it: nothing extends the run.
fn fallback(project: &Project, answers: &Answers, scope: &str) -> Option<(String, String)> {
    let mut ends: Vec<usize> = scope.match_indices(CALL).map(|(i, _)| i).collect();
    ends.push(scope.len());
    ends.into_iter().rev().find_map(|end| {
        let call = &scope[..end];
        let (function, name) = key_parts(call).filter(|_| !answers.contains_key(call))?;
        let value = project.get(function)?.function.fallback(name)?;
        Some((call.to_string(), value.value.clone()))
    })
}

/// The earliest budget that binds `step`, the step that asks for an answer, as (name, start, limit). Starts each budget
/// that begins now, in `clock`. `None` when no budget binds.
pub fn ask_budget(
    project: &Project,
    entry: &str,
    answers: &Answers,
    step: &StepResponse,
    clock: &mut Clock,
    now: u64,
) -> Option<(String, u64, u64)> {
    let first = binding(project, entry, answers, step, clock, now).into_iter().min_by_key(|(_, s, l, _)| s + l);
    first.map(|(name, start, limit, _)| (name, start, limit))
}

/// Refuses an answer that comes after a budget that bound the step which asked for it. The answer is for the key in
/// `clock.asked`. The run ends: the answer is not taken. `None` when the answer is in time.
pub fn late_answer(clock: &Clock, answers: &Answers, label: &str, now: u64) -> Option<StepResponse> {
    let key = clock.asked.as_deref()?;
    if !answers.contains_key(key) {
        return None;
    }
    let (budget, start, limit) = clock.asked_budget.clone()?;
    if now < start + limit {
        return None;
    }
    // The refused answer is not taken, so the timeout step does not list it.
    let mut taken = answers.clone();
    taken.remove(key);
    Some(timeout_step(key.to_string(), &taken, budget, start, limit, now, label))
}

/// The timeout step of a budget that passed at `now`: its name, its limit and the time spent, for the key the run waits on.
fn timeout_step(key: String, answers: &Answers, budget: String, start: u64, limit: u64, now: u64, label: &str) -> StepResponse {
    let elapsed = now - start;
    let what = if budget == "run" { label.to_string() } else { budget.clone() };
    let message = format!(
        "{what} passed its {} limit ({})",
        humantime::format_duration(Duration::from_millis(limit)),
        humantime::format_duration(Duration::from_millis(elapsed)),
    );
    StepResponse::Error {
        version: PROTOCOL_VERSION,
        message,
        key: Some(key),
        diagnostics: Vec::new(),
        answers: answers.clone(),
        trace: Vec::new(),
        reason: Some(TIMEOUT_REASON.to_string()),
        budget: Some(budget),
        limit_s: Some(limit / 1000),
        elapsed_s: Some(elapsed / 1000),
    }
}

/// When the first budget that binds `step` passes, in milliseconds since the epoch. `None` when no budget binds, so
/// the wait for an answer has no end. Starts the budgets that begin at `now`, as [`enforce`] does.
pub fn next_deadline(project: &Project, entry: &str, answers: &Answers, step: &StepResponse, clock: &mut Clock, now: u64) -> Option<u64> {
    step.asked()?;
    binding(project, entry, answers, step, clock, now).iter().map(|(_, s, l, _)| s + l).min()
}

/// The budgets that bind `step`, each as (name, start, limit in milliseconds, scope). A budget that begins now starts
/// at `now`. The scope is the function owner or the request key of the budget, and empty for the run. Empty when the
/// run has no clock start, so an old run has no budget.
fn binding(project: &Project, entry: &str, answers: &Answers, step: &StepResponse, clock: &mut Clock, now: u64) -> Vec<(String, u64, u64, String)> {
    let Some(started) = clock.started_at else { return Vec::new() };
    let mut budgets = Vec::new();
    if let Some(limit) = clock.limit_ms {
        budgets.push(("run".to_string(), started, limit, String::new()));
    }
    // The owner of the key the run waits on, such as `main.b>wait` for `main.b>wait.ok`.
    let waiting = step.asked().and_then(|key| key.rsplit_once('.')).map_or("", |(owner, _)| owner);
    for (owner, _) in owners(project, entry, answers) {
        // A call that has returned is not waiting: its budget ends with it, so it does not bind a later call.
        if owner.contains(CALL) && waiting != owner && !waiting.starts_with(&format!("{owner}.")) {
            continue;
        }
        let function = owner.rsplit_once(CALL).map_or(owner.as_str(), |(_, f)| f);
        let Some(limit) = project.get(function).and_then(|sf| sf.function.timeout.as_ref()).and_then(budget_ms) else {
            continue;
        };
        let start = *clock.starts.entry(format!("fn:{owner}")).or_insert(now);
        budgets.push((format!("function {function}"), start, limit, owner.clone()));
    }
    if let StepResponse::Request { key, function, response, .. } = step {
        let limit = project.get(function).and_then(|sf| sf.function.request_timeout(&response.name)).and_then(budget_ms);
        if let Some(limit) = limit {
            let start = *clock.starts.entry(format!("req:{key}")).or_insert(now);
            budgets.push((format!("request {key}"), start, limit, key.clone()));
        }
    }
    budgets
}

/// The limit of a budget text, in milliseconds. `None` for no limit, and for a text that does not parse (the checker
/// reports that, so no budget binds).
fn budget_ms(t: &crate::ast::Spanned<String>) -> Option<u64> {
    duration::millis(duration::parse(&t.value).ok().flatten())
}

#[cfg(test)]
#[path = "clock_tests.rs"]
mod tests;
