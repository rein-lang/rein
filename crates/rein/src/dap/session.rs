//! One debug session: a program walked by the step engine, with breakpoints, stops and answers.
//!
//! The step engine is stateless. A walk runs `rein_core::step::step` from the entry with every answer so far. It
//! returns at the first question, request or end it reaches, and follows hand-offs on the way. The answers and the
//! breakpoints live here, in the adapter. Nothing is evaluated outside the engine.
//!
//! The walk is synchronous. It runs until it stops, asks, or ends, then returns. A `rein/ask` event waits for a
//! `rein/answer` request. The answer resumes the walk.
//!
//! The `type` of a `rein/ask` event is `string`, `boolean`, `union` or `struct`, or the JSON Schema name of a format
//! input: `iri`, `email`, `date-time`, `uuid` and so on, as `rein step --json` gives them. A client that knows only
//! `string` shows a format input as text. Protocol version 1 is unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rein_core::ast::InputType;
use rein_core::project::Project;
use rein_core::step::{step, type_of, Answers, StepRequest, StepResponse, PROTOCOL_VERSION};
use serde_json::{json, Value};

use super::error::DapError;
use super::lines;
use super::wire::{arguments, command, Sender};
use crate::scopes;

const THREAD: i64 = 1;
// Variable references of the three scopes.
const INPUTS: i64 = 1;
const ANSWERS: i64 = 2;
const CURRENT: i64 = 3;

/// How a walk treats the first node it reaches.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Stop at the first node, with reason `entry`.
    Entry,
    /// Run to the next question, request, breakpoint or end.
    Continue,
    /// Stop at the next question or request, with reason `step`.
    Next,
}

impl Mode {
    /// The mode a walk resumes in after an answer. The entry stop is over, so the walk runs on.
    fn after_answer(self) -> Mode {
        if self == Mode::Entry {
            Mode::Continue
        } else {
            self
        }
    }
}

/// What the walk waits for: an answer to a question or request, or a `string` input.
#[derive(Clone)]
enum Waiting {
    Node { key: String, mode: Mode },
    Input { name: String, mode: Mode },
}

/// One stack frame: a function, its file, and the line of the node the walk is at.
struct Frame {
    function: String,
    file: PathBuf,
    line: usize,
}

/// Where a walk arrived: its trace, the line of the node, the event body, and what it waits for.
struct Arrival {
    trace: Vec<String>,
    line: usize,
    body: Value,
    waiting: Option<Waiting>,
}

#[derive(Default)]
pub struct Session {
    sender: Sender,
    out: Vec<Value>,
    done: bool,
    project: Option<Rc<Project>>,
    entry: String,
    /// The `string` inputs of the entry function, by name.
    inputs: BTreeMap<String, String>,
    answers: Answers,
    stop_on_entry: bool,
    /// Run without the debugger: no breakpoints and no stops. Questions are still asked.
    no_debug: bool,
    breakpoints: BTreeMap<PathBuf, BTreeSet<usize>>,
    waiting: Option<Waiting>,
    /// Whether the client was already asked what the walk waits for. A continue or a step then sends no second ask.
    asked: bool,
    /// Whether `configurationDone` came before `launch`, so `launch` starts the walk.
    configured: bool,
    frames: Vec<Frame>,
    /// The variables of the `Current step` scope.
    current: Vec<(String, String)>,
    /// How many trace entries the last arrival passed. Hand-offs past this count are new.
    seen: usize,
}

impl Session {
    /// Whether the client ended the session. The server exits after the reply.
    pub fn finished(&self) -> bool {
        self.done
    }

    /// Handles one client request. Returns every message to send back, in order: the response, then events.
    pub fn handle(&mut self, request: &Value) -> Vec<Value> {
        let args = arguments(request);
        match command(request) {
            "initialize" => {
                self.reply(request, json!({"supportsConfigurationDoneRequest": true}));
                let event = self.sender.event("initialized", json!({}));
                self.out.push(event);
            }
            "launch" => match self.launch(&args) {
                Ok(()) => {
                    self.reply(request, json!({}));
                    if self.configured {
                        self.start();
                    }
                }
                Err(error) => self.refuse(request, &error),
            },
            "setBreakpoints" => match self.set_breakpoints(&args) {
                Ok(body) => self.reply(request, body),
                Err(error) => self.refuse(request, &error),
            },
            "configurationDone" => {
                self.reply(request, json!({}));
                if self.project.is_some() {
                    self.start();
                } else {
                    self.configured = true;
                }
            }
            "threads" => self.reply(
                request,
                json!({"threads": [{"id": THREAD, "name": "rein"}]}),
            ),
            "stackTrace" => {
                let body = self.stack_trace();
                self.reply(request, body);
            }
            "scopes" => {
                let scopes = json!({"scopes": [scope("Inputs", INPUTS), scope("Answers", ANSWERS), scope("Current step", CURRENT)]});
                self.reply(request, scopes);
            }
            "variables" => {
                let reference = args
                    .get("variablesReference")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let body = self.variables(reference);
                self.reply(request, body);
            }
            "continue" => {
                self.reply(request, json!({"allThreadsContinued": true}));
                self.go_on(Mode::Continue);
            }
            "next" | "stepIn" | "stepOut" => {
                self.reply(request, json!({}));
                self.go_on(Mode::Next);
            }
            "rein/answer" => match self.accept(&args) {
                Ok(mode) => {
                    self.reply(request, json!({}));
                    self.resume(mode, false);
                }
                Err(error) => {
                    self.refuse(request, &error);
                    // The client was asked this question, so it is asked again in the mode it waits in. The reason
                    // comes first, so the user sees why the question comes back.
                    if let Some(mode) = self.reask_mode(&args) {
                        let output = self.stderr(&error);
                        self.out.push(output);
                        self.resume(mode, true);
                    }
                }
            },
            "disconnect" | "terminate" => {
                self.reply(request, json!({}));
                self.done = true;
            }
            "evaluate" => self.refuse(request, &DapError::NotSupported),
            other => self.refuse(request, &DapError::Unsupported(other.to_string())),
        }
        std::mem::take(&mut self.out)
    }

    /// The messages for a message that cannot be read: a failed response, then an `output` event with the same
    /// text. A client drops a response that matches no request, so the event is what the user sees.
    pub fn reject(&mut self, error: &DapError) -> Vec<Value> {
        let response = self.sender.fail(&Value::Null, error);
        vec![response, self.stderr(error)]
    }

    /// The `output` event that shows `error` to the user, on the error stream, with a newline.
    fn stderr(&mut self, error: &DapError) -> Value {
        self.sender.event(
            "output",
            json!({"category": "stderr", "output": format!("{error}\n")}),
        )
    }

    fn start(&mut self) {
        let mode = if self.stop_on_entry {
            Mode::Entry
        } else {
            Mode::Continue
        };
        self.resume(mode, false);
    }

    fn reply(&mut self, request: &Value, body: Value) {
        let message = self.sender.ok(request, body);
        self.out.push(message);
    }

    fn refuse(&mut self, request: &Value, error: &DapError) {
        let message = self.sender.fail(request, error);
        self.out.push(message);
    }

    fn launch(&mut self, args: &Value) -> Result<(), DapError> {
        let program = args
            .get("program")
            .and_then(Value::as_str)
            .ok_or(DapError::NoProgram)?;
        let (root, default_entry) = scopes::locate(program).map_err(DapError::Locate)?;
        let project = scopes::load_linked(&root).map_err(DapError::Unreadable)?;
        self.entry = args
            .get("entry")
            .and_then(Value::as_str)
            .map_or(default_entry, str::to_string);
        self.inputs = pairs(args.get("inputs"));
        self.answers = pairs(args.get("answers"));
        self.stop_on_entry = args
            .get("stopOnEntry")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.no_debug = args
            .get("noDebug")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // Without the debugger there is no entry stop, and an entry walk would wait for one.
        self.stop_on_entry &= !self.no_debug;
        self.project = Some(Rc::new(project));
        self.seen = 1;
        self.asked = false;
        self.waiting = None;
        Ok(())
    }

    fn set_breakpoints(&mut self, args: &Value) -> Result<Value, DapError> {
        let path = args
            .pointer("/source/path")
            .and_then(Value::as_str)
            .ok_or(DapError::NoPath)?;
        let lines: Vec<usize> = args
            .get("breakpoints")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|b| b.get("line")?.as_u64())
                    .map(|l| l as usize)
                    .collect()
            })
            .unwrap_or_default();
        self.breakpoints.insert(
            lines::canonical(Path::new(path)),
            lines.iter().copied().collect(),
        );
        // Every line is checked against the launched program. A line that is refused says why.
        let stops = lines::stoppable(Path::new(path), self.project.as_deref());
        let verified: Vec<Value> = lines
            .iter()
            .map(|&line| {
                let refusal = match &stops {
                    Ok(map) => lines::stop_at(map, line).err().map(|e| e.to_string()),
                    Err(e) => Some(e.to_string()),
                };
                match refusal {
                    Some(message) => json!({"verified": false, "line": line, "message": message}),
                    None => json!({"verified": true, "line": line}),
                }
            })
            .collect();
        Ok(json!({"breakpoints": verified}))
    }

    /// Validates and stores an answer. Returns the mode to resume in. Nothing is stored when the answer is refused.
    fn accept(&mut self, args: &Value) -> Result<Mode, DapError> {
        let key = args
            .get("key")
            .and_then(Value::as_str)
            .ok_or(DapError::NoKey)?
            .to_string();
        let value = args.get("value").map(text).unwrap_or_default();
        match self.waiting.clone() {
            Some(Waiting::Node { key: waiting, mode }) if waiting == key => {
                let previous = self.answers.insert(key.clone(), value);
                if let Some(message) = self.refusal(&key) {
                    match previous {
                        Some(old) => self.answers.insert(key, old),
                        None => self.answers.remove(&key),
                    };
                    return Err(DapError::Refused(message));
                }
                self.waiting = None;
                Ok(mode)
            }
            Some(Waiting::Input { name, mode }) if name == key => {
                if let Some(message) = self.input_refusal(&name, &value) {
                    return Err(DapError::Refused(message));
                }
                self.inputs.insert(name, value);
                self.waiting = None;
                Ok(mode)
            }
            _ => Err(DapError::NoQuestion(key)),
        }
    }

    /// The mode of the open question that `args` answers, when the client was asked it. A refused answer is asked
    /// again in this mode. `None` at a breakpoint stop, which asked nothing, or for another key.
    fn reask_mode(&self, args: &Value) -> Option<Mode> {
        let key = args.get("key").and_then(Value::as_str)?;
        if !self.asked {
            return None;
        }
        match &self.waiting {
            Some(Waiting::Node { key: k, mode }) | Some(Waiting::Input { name: k, mode })
                if k == key =>
            {
                Some(*mode)
            }
            _ => None,
        }
    }

    /// The format check of an entry input, as `rein step` runs it. `None` when the value passes, or the input is not
    /// a format. A refused value is not stored, so the same question is asked again.
    fn input_refusal(&self, name: &str, value: &str) -> Option<String> {
        let project = self.project.as_ref()?;
        let function = &project.get(&self.entry)?.function;
        let input = function.text_inputs().find(|i| i.name.value == name)?;
        match &input.ty {
            InputType::Format(format) => format.check(name, value).err(),
            _ => None,
        }
    }

    /// The step engine's error for `key`, if it refuses the answers so far.
    fn refusal(&self, key: &str) -> Option<String> {
        let project = self.project.as_ref()?;
        match step(project, &self.request()) {
            StepResponse::Error {
                message,
                key: Some(k),
                ..
            } if k == key => Some(message),
            _ => None,
        }
    }

    /// Runs on from a stop in `mode`. At an open question, the client was asked already: the answer resumes in
    /// `mode`, and no second ask is sent. Else the walk runs.
    fn go_on(&mut self, mode: Mode) {
        if self.asked {
            if let Some(waiting) = self.waiting.as_mut() {
                match waiting {
                    Waiting::Node { mode: m, .. } | Waiting::Input { mode: m, .. } => *m = mode,
                }
                return;
            }
        }
        self.walk(mode, true);
    }

    /// Asks for the next missing `string` input, or walks the program.
    fn resume(&mut self, mode: Mode, skip: bool) {
        if let Some((name, ty, description)) = self.missing_input() {
            self.waiting = Some(Waiting::Input {
                name: name.clone(),
                mode,
            });
            let body = json!({"key": name, "kind": "input", "name": name, "type": ty, "question": description});
            let event = self.sender.event("rein/ask", body);
            self.out.push(event);
            self.asked = true;
            return;
        }
        self.walk(mode, skip);
    }

    /// The first `string` or format input of the entry that has no value yet, with its type and description.
    fn missing_input(&self) -> Option<(String, String, String)> {
        let project = self.project.as_ref()?;
        let function = &project.get(&self.entry)?.function;
        function.text_inputs().find(|i| !self.inputs.contains_key(&i.name.value)).map(|i| {
            let (ty, _) = type_of(i);
            (i.name.value.clone(), ty, i.description.value.clone())
        })
    }

    /// Runs the step engine once and records where it arrived. `skip` leaves out a breakpoint on the node the
    /// walk stopped at last time, so a continue does not stop there again.
    fn walk(&mut self, mode: Mode, skip: bool) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let arrival = match step(&project, &self.request()) {
            StepResponse::Error { message, .. } => {
                let output = self.stderr(&DapError::Step(message));
                self.out.push(output);
                self.end();
                return;
            }
            StepResponse::Done {
                instruction, trace, ..
            } => {
                let line = trace
                    .last()
                    .map_or(1, |f| lines::done(&project, f, &instruction));
                let body = json!({"kind": "done", "instruction": instruction});
                Arrival {
                    trace,
                    line,
                    body,
                    waiting: None,
                }
            }
            StepResponse::Question {
                key,
                function,
                name,
                r#type,
                options,
                description,
                trace,
                ..
            } => {
                let line = project
                    .get(&function)
                    .map_or(1, |sf| lines::question(sf, &name));
                let body = json!({"key": key, "kind": "question", "name": name, "type": r#type, "options": options, "question": description, "function": function});
                let waiting = Waiting::Node {
                    key,
                    mode: mode.after_answer(),
                };
                Arrival {
                    trace,
                    line,
                    body,
                    waiting: Some(waiting),
                }
            }
            StepResponse::Request {
                key,
                function,
                instruction,
                response,
                trace,
                ..
            } => {
                // After an `await` callee ends, the request is the caller's: drop the callee's hops from the stack.
                let trace = match trace.iter().rposition(|f| *f == function) {
                    Some(i) => trace[..=i].to_vec(),
                    None => trace,
                };
                let line = project
                    .get(&function)
                    .map_or(1, |sf| lines::request(sf, &response.name));
                let body = json!({"key": key, "kind": "request", "name": response.name, "type": response.r#type, "options": response.options, "question": response.description, "instruction": instruction, "fields": response.fields});
                let waiting = Waiting::Node {
                    key,
                    mode: mode.after_answer(),
                };
                Arrival {
                    trace,
                    line,
                    body,
                    waiting: Some(waiting),
                }
            }
        };
        self.arrive(&project, arrival, mode, skip);
    }

    fn arrive(&mut self, project: &Project, at: Arrival, mode: Mode, skip: bool) {
        self.asked = false;
        let file = at
            .trace
            .last()
            .and_then(|f| project.get(f))
            .map(|sf| sf.path.clone())
            .unwrap_or_default();
        let hit = !skip && !self.no_debug && self.hit(project, &at.trace, &file, at.line);
        self.frames = frames(project, &at.trace, at.line);
        self.current = current(&at.body, &file, at.line);
        self.seen = at.trace.len();
        self.waiting = at.waiting.clone();
        let Some(_) = at.waiting else {
            if hit {
                self.stop("breakpoint");
            } else {
                let instruction = at.body.get("instruction").map(text).unwrap_or_default();
                let output = self.sender.event(
                    "output",
                    json!({"category": "console", "output": format!("{instruction}\n")}),
                );
                self.out.push(output);
                self.end();
            }
            return;
        };
        if hit {
            self.stop("breakpoint");
        } else if mode == Mode::Entry && !skip {
            self.stop("entry");
        } else {
            if !skip {
                self.stop(if mode == Mode::Next { "step" } else { "pause" });
            }
            let ask = self.sender.event("rein/ask", at.body);
            self.out.push(ask);
            self.asked = true;
        }
    }

    /// Whether a breakpoint is set on the node at `line` of `file`, or on a hand-off the walk passed since the last
    /// arrival. A hand-off stop is reported at the node the walk reaches after it.
    fn hit(&self, project: &Project, trace: &[String], file: &Path, line: usize) -> bool {
        if self.breakpoint_at(file, line) {
            return true;
        }
        (self.seen.max(1)..trace.len()).any(|i| {
            let caller = &trace[i - 1];
            let Some(sf) = project.get(caller) else {
                return false;
            };
            self.breakpoint_at(&sf.path, lines::handoff(project, caller, &trace[i]))
        })
    }

    fn breakpoint_at(&self, file: &Path, line: usize) -> bool {
        self.breakpoints
            .get(&lines::canonical(file))
            .is_some_and(|lines| lines.contains(&line))
    }

    fn stop(&mut self, reason: &str) {
        // ponytail: with no_debug the client gets no stopped event, so VS Code shows the program as running.
        if self.no_debug {
            return;
        }
        let event = self.sender.event(
            "stopped",
            json!({"reason": reason, "threadId": THREAD, "allThreadsStopped": true}),
        );
        self.out.push(event);
    }

    fn end(&mut self) {
        self.waiting = None;
        let event = self.sender.event("terminated", json!({}));
        self.out.push(event);
    }

    fn stack_trace(&self) -> Value {
        let frames: Vec<Value> = self
            .frames
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let name = f
                    .file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                json!({
                    "id": i + 1,
                    "name": f.function,
                    "source": {"name": name, "path": f.file.display().to_string()},
                    "line": f.line,
                    "column": 1,
                })
            })
            .collect();
        json!({"stackFrames": frames, "totalFrames": self.frames.len()})
    }

    fn variables(&self, reference: i64) -> Value {
        let pairs: Vec<(String, String)> = match reference {
            INPUTS => self
                .inputs
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            ANSWERS => self
                .answers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            CURRENT => self.current.clone(),
            _ => Vec::new(),
        };
        let variables: Vec<Value> = pairs
            .into_iter()
            .map(|(name, value)| json!({"name": name, "value": value, "variablesReference": 0}))
            .collect();
        json!({"variables": variables})
    }

    fn request(&self) -> StepRequest {
        StepRequest {
            version: PROTOCOL_VERSION,
            entry: self.entry.clone(),
            answers: self.answers.clone(),
            flow: None,
            inputs: self.inputs.clone(),
            walk: false,
        }
    }
}

fn scope(name: &str, reference: i64) -> Value {
    json!({"name": name, "variablesReference": reference, "expensive": false})
}

/// The stack, top frame first. Each caller's line is its hand-off to the frame above it.
fn frames(project: &Project, trace: &[String], line: usize) -> Vec<Frame> {
    let mut out = Vec::new();
    for i in (0..trace.len()).rev() {
        let Some(sf) = project.get(&trace[i]) else {
            continue;
        };
        let at = if i + 1 == trace.len() {
            line
        } else {
            lines::handoff(project, &trace[i], &trace[i + 1])
        };
        out.push(Frame {
            function: trace[i].clone(),
            file: sf.path.clone(),
            line: at,
        });
    }
    out
}

/// The `Current step` variables: the event body, then the file and line of the node.
fn current(body: &Value, file: &Path, line: usize) -> Vec<(String, String)> {
    let mut vars: Vec<(String, String)> = body
        .as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), text(v))).collect())
        .unwrap_or_default();
    vars.push(("file".to_string(), file.display().to_string()));
    vars.push(("line".to_string(), line.to_string()));
    vars
}

/// A JSON value as the text the user sees. Strings are unquoted, lists joined, null is empty.
fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(" | "),
        other => other.to_string(),
    }
}

/// The entries of a JSON object as text pairs. Missing or non-object values give no pairs.
fn pairs(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .map(|o| o.iter().map(|(k, v)| (k.clone(), text(v))).collect())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
