//! A live run: a flow held in memory while an agent or a person answers it. `rein run` drives one
//! over stdio. `rein serve --mcp` holds many. Each step comes from `rein_core::step`, so the
//! evaluator is not duplicated here.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rein_core::clock::{self, Clock};
use rein_core::project::Project;
use rein_core::step::{invalid_request, step, Answers, StepRequest, StepResponse, PROTOCOL_VERSION};
use serde_json::Value;

use crate::cli::{exit_code, field_lines, load_flow, parse_inputs, print_step, shown_type};
use crate::run_log::Log;

/// One live run. It keeps its answers and the step it waits on.
pub struct Run {
    project: Project,
    request: StepRequest,
    last: StepResponse,
    /// The run's clock. A budget that passes ends the run with a timeout step.
    clock: Clock,
}

impl Run {
    pub fn start(project: Project, entry: String) -> Run {
        Run::start_with(project, entry, BTreeMap::new(), None)
    }

    /// Starts a run with the `--input` values of the entry function. `timeout` is the `--timeout` text, or `None` for
    /// `REIN_TIMEOUT`, else the `@timeout` of the entry. A budget that does not read is an error step.
    pub fn start_with(project: Project, entry: String, inputs: BTreeMap<String, String>, timeout: Option<&str>) -> Run {
        let env = std::env::var("REIN_TIMEOUT").ok();
        let limit = clock::run_limit(&project, &entry, timeout, env.as_deref());
        let request = StepRequest { version: PROTOCOL_VERSION, entry, answers: Answers::new(), flow: None, inputs, walk: false };
        let (last, limit) = match limit {
            Ok(limit) => (step(&project, &request), limit),
            Err(message) => (invalid_request(message), None),
        };
        let mut run = Run { project, request, last, clock: Clock::start(now_ms(), limit) };
        run.check();
        run
    }

    /// Checks the budgets of the step the run waits on. A budget that passed ends the run with its timeout step.
    /// Returns true when the run ended by a timeout.
    fn check(&mut self) -> bool {
        let label = format!("run {RUN_ID}");
        let now = now_ms();
        if let Some(timeout) = clock::enforce(&self.project, &self.request.entry, &self.request.answers, &self.last, &mut self.clock, &label, now) {
            self.last = timeout;
        }
        matches!(self.last, StepResponse::Timeout { .. })
    }

    /// When the first budget of the step the run waits on passes, in milliseconds since the epoch. `None` when none binds.
    fn next_deadline(&mut self) -> Option<u64> {
        clock::next_deadline(&self.project, &self.request.entry, &self.request.answers, &self.last, &mut self.clock, now_ms())
    }

    /// The step the run waits on, or the step it ended with.
    pub fn last(&self) -> &StepResponse {
        &self.last
    }

    /// The key the run waits on. `None` when the run ended.
    pub fn asked(&self) -> Option<&str> {
        self.last.asked()
    }

    /// Answers `key` (default: the asked key) and steps. An error step leaves the run as it was. An answer that comes
    /// after a passed budget is not taken: the run ends with its timeout step.
    pub fn answer(&mut self, key: Option<String>, value: String) -> StepResponse {
        self.check();
        if matches!(self.last, StepResponse::Timeout { .. }) {
            return self.last.clone();
        }
        let Some(asked) = self.asked() else {
            return invalid_request("the run has ended; start a new one");
        };
        let key = key.unwrap_or_else(|| asked.to_string());
        if self.request.answers.contains_key(&key) {
            return invalid_request(format!("answer `{key}` given twice"));
        }
        let mut tried = self.request.clone();
        tried.answers.insert(key, value);
        let next = step(&self.project, &tried);
        if matches!(next, StepResponse::Error { .. }) {
            return next;
        }
        self.request = tried;
        self.last = next;
        self.check();
        self.last.clone()
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The run id that `rein run` writes to its log. One process runs one run.
const RUN_ID: &str = "run-1";

/// `rein run`: writes one step per line and reads one answer per line, until the flow ends.
pub fn run(flow: Option<String>, root: Option<PathBuf>, entry: Option<String>, input: Vec<String>, timeout: Option<String>, json: bool) -> u8 {
    let program = flow.clone();
    let (project, default_entry) = match load_flow(root, flow) {
        Ok(found) => found,
        Err(message) => {
            let response = invalid_request(message);
            show(&response, json);
            return exit_code(&response);
        }
    };
    let entry = entry.unwrap_or(default_entry);
    let inputs = match parse_inputs(&input) {
        Ok(inputs) => inputs,
        Err(message) => {
            let response = invalid_request(message);
            show(&response, json);
            return exit_code(&response);
        }
    };
    let mut run = Run::start_with(project, entry.clone(), inputs, timeout.as_deref());
    let mut log = Log::process("run");
    log.start(Some(RUN_ID), program.as_deref(), &entry, run.last());
    let code = drive(&mut run, &mut log, json);
    log.stop(RUN_ID);
    code
}

/// Shows steps and reads answers until the run ends or stdin closes.
fn drive(run: &mut Run, log: &mut Log, json: bool) -> u8 {
    let lines = stdin_lines();
    loop {
        show(run.last(), json);
        if run.asked().is_none() {
            return exit_code(run.last());
        }
        // End of input leaves the run waiting. The exit code says for what, as with `rein step`.
        let Some(line) = next_line(run, &lines) else {
            if matches!(run.last(), StepResponse::Timeout { .. }) {
                log.timeout(RUN_ID, run.last());
                show(run.last(), json);
            }
            return exit_code(run.last());
        };
        let asked = run.asked().unwrap_or_default().to_string();
        let (key, value, next) = match parse_answer(&line, json) {
            Err(message) => (asked, line, invalid_request(message)),
            Ok((key, value)) => {
                let logged_key = key.clone().unwrap_or(asked);
                let next = run.answer(key, value.clone());
                (logged_key, value, next)
            }
        };
        log.answer(RUN_ID, &key, &value, &next);
        if matches!(next, StepResponse::Timeout { .. }) {
            log.timeout(RUN_ID, &next);
        }
        // A bad answer does not end the run: show the error, then ask the same step again.
        if matches!(next, StepResponse::Error { .. }) {
            show(&next, json);
        }
    }
}

/// The lines of stdin, read on a thread, so the run can wait for one with a deadline. The thread ends with the process.
fn stdin_lines() -> Receiver<io::Result<String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// The next line of input, or `None` at the end of input. While the run waits, its budgets run: when the first one
/// passes, the run ends with its timeout step and `None` is returned.
fn next_line(run: &mut Run, lines: &Receiver<io::Result<String>>) -> Option<String> {
    loop {
        let Some(deadline) = run.next_deadline() else {
            return lines.recv().ok()?.ok();
        };
        match lines.recv_timeout(Duration::from_millis(deadline.saturating_sub(now_ms()))) {
            Ok(line) => return line.ok(),
            Err(RecvTimeoutError::Timeout) => {
                if run.check() {
                    return None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// One answer line. JSON mode takes `{"key": "...", "value": "..."}`, where `key` is optional.
/// Text mode takes the bare value for the asked key.
fn parse_answer(line: &str, json: bool) -> Result<(Option<String>, String), String> {
    if !json {
        let value = line.trim();
        if value.is_empty() {
            return Err("type a value, then press Enter".into());
        }
        return Ok((None, value.to_string()));
    }
    let v: Value = serde_json::from_str(line).map_err(|e| format!("invalid answer JSON: {e}"))?;
    let key = v.get("key").and_then(Value::as_str).map(str::to_string);
    let value = match v.get("value") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        // A struct answer: the object is the value, as the JSON text `rein step --answer` takes.
        Some(object @ Value::Object(_)) => object.to_string(),
        _ => return Err("an answer line needs a string, boolean or object `value`".into()),
    };
    Ok((key, value))
}

/// One step: a JSON line, or text with a `> ` prompt when an answer is due.
fn show(response: &StepResponse, json: bool) {
    if json {
        println!("{}", serde_json::to_string(response).unwrap_or_default());
        return;
    }
    let Some(lines) = prompt_lines(response) else {
        return print_step(response, false);
    };
    for line in &lines {
        println!("{line}");
    }
    if matches!(response, StepResponse::Done { .. }) {
        return;
    }
    print!("> ");
    let _ = io::stdout().flush();
}

/// The text lines of one step. `None` for an error step, which `print_step` shows.
fn prompt_lines(response: &StepResponse) -> Option<Vec<String>> {
    Some(match response {
        StepResponse::Question { key, r#type, options, description, .. } => {
            vec![format!("question: {key}: {} - {description}", shown_type(r#type, options))]
        }
        StepResponse::Request { key, instruction, response, .. } => {
            let mut lines = vec![
                format!("request: {instruction}"),
                format!("then answer: {key}: {} - {}", shown_type(&response.r#type, &response.options), response.description),
                response.answer.clone(),
            ];
            lines.extend(field_lines(response.fields.as_deref().unwrap_or_default()));
            lines
        }
        StepResponse::Done { instruction, trace, .. } => vec![instruction.clone(), format!("trace: {}", trace.join(" -> "))],
        StepResponse::Error { .. } | StepResponse::Timeout { .. } => return None,
    })
}

#[cfg(test)]
#[path = "live_run_tests.rs"]
mod tests;
