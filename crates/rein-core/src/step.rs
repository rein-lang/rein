//! Stateless stepping of a whole flow, for agents and any other caller.
//!
//! Each call takes the project and every answer so far. It returns the next question, the next
//! request, the final instruction, or an error. Nothing is kept between calls. Stepping is pure:
//! no I/O, no clock, no randomness. Loading the project is I/O and stays outside this module.
//!
//! The types here are the wire protocol, version [`PROTOCOL_VERSION`]. A CLI, a daemon, or an MCP or
//! JSON-RPC server sends a [`StepRequest`] and returns a [`StepResponse`] unchanged. A loaded
//! [`Project`] is `Send + Sync`, so a daemon can load it once and step many requests.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::ast::{walk_stmts, Awaited, Binding, Function, Input, InputType, ReturnValue, Stmt, Struct, Value};
use crate::diagnostic::{line_col, Severity};
use crate::eval::{self, Outcome};
use crate::project::{Project, ENTRY};

pub const PROTOCOL_VERSION: u32 = 1;

/// The `reason` of an error step that a budget ended.
pub const TIMEOUT_REASON: &str = "timeout";

/// Most functions one call may visit. A flow that goes past it is treated as a reference cycle.
const HOP_LIMIT: usize = 64;

/// The answers so far, keyed by `<function path>.<name>`, such as `merge_pr.ci` or `answer/faq.solved`.
///
/// A struct answer is a JSON object. In memory it is the object's JSON text. On the wire it is a real JSON object.
pub type Answers = BTreeMap<String, String>;

/// Serde for [`Answers`]: a struct answer is a JSON object on the wire, every other answer a string.
mod answers_json {
    use super::Answers;
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(answers: &Answers, s: S) -> Result<S::Ok, S::Error> {
        let wire: BTreeMap<&String, Value> = answers
            .iter()
            .map(|(k, v)| {
                let object = serde_json::from_str::<Value>(v).ok().filter(Value::is_object);
                (k, object.unwrap_or_else(|| Value::String(v.clone())))
            })
            .collect();
        serde::Serialize::serialize(&wire, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Answers, D::Error> {
        let wire = BTreeMap::<String, Value>::deserialize(d)?;
        Ok(wire.into_iter().map(|(k, v)| (k, if let Value::String(t) = v { t } else { v.to_string() })).collect())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRequest {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Function path to start from. Default `main`.
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default, with = "answers_json")]
    pub answers: Answers,
    /// Flow name to step, resolved by the caller through `flows::resolve`. Absent when the caller
    /// passes a root instead. The stepping itself ignores it: it runs on the project it is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    /// The values of the entry function's `string`, format and schema parameters, by name. The agent is never asked for them.
    /// `input` is accepted too, since agents send it: the stdin request has no other field of that name.
    #[serde(default, alias = "input", skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, String>,
    /// True for a walk with stand-in input values, such as rein graph or the debug walk: format checks are skipped,
    /// because the values are not real.
    #[serde(skip)]
    pub walk: bool,
}

fn default_version() -> u32 {
    PROTOCOL_VERSION
}

fn default_entry() -> String {
    ENTRY.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepResponse {
    /// A parameter is needed. Answer `key`, then step again.
    Question {
        version: u32,
        key: String,
        function: String,
        name: String,
        r#type: String,
        options: Option<Vec<String>>,
        description: String,
        /// The key form and answer shape, such as ``answer `main.ok` with a bare value: true or false``.
        #[serde(default)]
        answer: String,
        #[serde(with = "answers_json")]
        answers: Answers,
        trace: Vec<String>,
    },
    /// The agent must do `instruction`, then answer `response`, then step again.
    Request {
        version: u32,
        key: String,
        function: String,
        instruction: String,
        response: ResponseSpec,
        #[serde(with = "answers_json")]
        answers: Answers,
        trace: Vec<String>,
    },
    /// The flow ended. `instruction` is what the agent does next.
    Done {
        version: u32,
        instruction: String,
        #[serde(with = "answers_json")]
        answers: Answers,
        trace: Vec<String>,
    },
    /// The run failed. With `reason` `timeout`, a budget passed while the run waited on `key`; the run has ended, and
    /// every later call gives this again. A caller tells a budget from a failure by `reason`.
    Error {
        version: u32,
        message: String,
        /// The answer key the message is about, when there is one.
        key: Option<String>,
        diagnostics: Vec<StepDiagnostic>,
        #[serde(with = "answers_json")]
        answers: Answers,
        trace: Vec<String>,
        /// `timeout` when a budget passed; absent for any other failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// The budget that passed: `run`, `function <name>`, or `request <key>`. Set with `reason` `timeout`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget: Option<String>,
        /// The limit and the time that passed, in whole seconds. Set with `reason` `timeout`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_s: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_s: Option<u64>,
    },
}

/// The answer a request asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseSpec {
    pub name: String,
    pub r#type: String,
    pub options: Option<Vec<String>>,
    pub description: String,
    /// The fields of a struct answer, when `type` is `struct`. The answer is a JSON object with exactly these fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<FieldSpec>>,
    /// The key form and answer shape, such as ``answer `main.pick` with one JSON object: {"pr": string}``.
    #[serde(default)]
    pub answer: String,
}

/// One field of a struct answer. `type` is `boolean`, `union` or `string`; a union lists its `options`.
/// `schema` is the JSON Schema of a format type, such as `{"type": "string", "format": "iri"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldSpec {
    pub name: String,
    pub r#type: String,
    pub options: Option<Vec<String>>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<serde_json::Value>,
}

/// One error from the checker. `file` is the project path, such as `ci/fix.rein`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepDiagnostic {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

/// Steps the flow from `req.entry` as far as the answers allow.
pub fn step(project: &Project, req: &StepRequest) -> StepResponse {
    run(project, req, &mut Vec::new())
}

/// The value that a walk gives an unset `string` or format input: `<name>`.
pub fn walk_value(input: &Input) -> String {
    format!("<{}>", input.name.value)
}

/// The owner of each function a step walks, in walk order, as [`scoped`] gives it: `main`, then `main.b>fn`.
/// `rein graph` reads a function's answers through the first of its owners. An unset `string` or format input of
/// `entry` is walked with [`walk_value`]: no condition reads an input, so the walk is the same as with the real inputs.
/// The walk sets [`StepRequest::walk`], so it checks no format. Each owner comes with the values passed to that visit,
/// so a walk reads a passed `boolean` as `rein step` does.
pub fn owners(project: &Project, entry: &str, answers: &Answers) -> Vec<(String, BTreeMap<String, String>)> {
    let inputs = project.get(entry).map_or_else(BTreeMap::new, |sf| {
        sf.function.text_inputs().map(|i| (i.name.value.clone(), walk_value(i))).collect()
    });
    let req = StepRequest { version: PROTOCOL_VERSION, entry: entry.to_string(), answers: answers.clone(), flow: None, inputs, walk: true };
    let mut owners = Vec::new();
    run(project, &req, &mut owners);
    owners
}

/// [`step`], pushing the owner of each function it walks, and its passed values, to `owners`.
fn run(project: &Project, req: &StepRequest, owners: &mut Vec<(String, BTreeMap<String, String>)>) -> StepResponse {
    let answers = req.answers.clone();
    if req.version != PROTOCOL_VERSION {
        return invalid_request(format!(
            "unsupported protocol version {}; this build speaks {PROTOCOL_VERSION}",
            req.version
        ));
    }
    let errors = error_diagnostics(project, &req.entry);
    if !errors.is_empty() {
        let message = format!(
            "project has {} error(s); run `rein check` and fix them",
            errors.len()
        );
        return failure(message, None, errors, answers, Vec::new());
    }
    if let Err((key, message)) = check_answers(project, req) {
        // The caller resends its answers, so the rejected one must be named to drop.
        let message = format!("{message}; drop `{key}` from the answers you send");
        return failure(message, Some(key), Vec::new(), answers, Vec::new());
    }
    let Some(entry) = project.get(&req.entry) else {
        return failure(
            format!("unknown function `{}`", req.entry),
            None,
            Vec::new(),
            answers,
            Vec::new(),
        );
    };
    if entry.function.is_template() {
        let message = "templates are called from functions, not run";
        return failure(message, None, Vec::new(), answers, Vec::new());
    }
    if let Err(message) = check_entry_inputs(&entry.function, &req.inputs, req.walk) {
        return failure(message, None, Vec::new(), answers, Vec::new());
    }

    let mut trace = Vec::new();
    let mut current = req.entry.clone();
    // The passed values of the function being run, with the qualified path of each callback. The entry gets them
    // from the request; a hand-off passes a value for every parameter of the target, bound by name.
    let mut strings = match entry_values(project, &entry.function, &req.inputs) {
        Ok(values) => values,
        Err(message) => return failure(message, None, Vec::new(), answers, Vec::new()),
    };
    // How often each function was entered in each call scope in this call. A later visit has its own answers.
    let mut visits: HashMap<String, usize> = HashMap::new();
    // The key prefix of the call being walked: empty at the top, else the caller's answer key, such as `main.b`.
    let mut scope = String::new();
    // The callers that wait in an `await`, innermost last: the function, its owner key, and the answer the callee's
    // text fills.
    let mut callers: Vec<(String, String, String)> = Vec::new();
    for _ in 0..HOP_LIMIT {
        trace.push(current.clone());
        let Some(sf) = project.get(&current) else {
            let error = failure(format!("unknown function `{current}`"), None, Vec::new(), answers, trace);
            return recover(project, req, owners, &callers, error);
        };
        // The owner of this visit's answer keys: `fn`, `fn#2` on a later visit, or `main.b>fn` inside the call `main.b`.
        let visit = visits.entry(scoped(&scope, &current)).or_insert(0);
        let owner = scoped(&scope, &visit_key(&current, visit));
        owners.push((owner.clone(), strings.clone()));
        let mut inputs = inputs_of(&owner, &req.answers);
        inputs.extend(strings.iter().map(|(k, v)| (k.clone(), v.clone())));
        let outcome = match eval::run(&sf.function, &inputs, &project.bindings(&current), req.walk) {
            Ok(outcome) => outcome,
            Err(message) => return recover(project, req, owners, &callers, failure(message, None, Vec::new(), answers, trace)),
        };
        match outcome {
            // Auto-follow: the agent does not need to see a hop that asks nothing.
            Outcome::Ref { target, args } => match bind(project, &target, args, req.walk) {
                Ok((target, bound)) => (current, strings) = (target, bound),
                Err(message) => return recover(project, req, owners, &callers, failure(message, None, Vec::new(), answers, trace)),
            },
            // A call with return: walk the callee as a hand-off, and remember who waits for its text.
            Outcome::Call { target, args, response } => match bind(project, &target, args, req.walk) {
                Ok((target, bound)) => {
                    // Each call gets its own keys, so a second call of `fn`, or a recursive call, asks again.
                    let caller = std::mem::replace(&mut current, target);
                    scope = format!("{owner}.{response}");
                    callers.push((caller, owner, response));
                    strings = bound;
                }
                // The call itself failed to start, so its own fallback comes first.
                Err(message) => {
                    callers.push((current, owner, response));
                    return recover(project, req, owners, &callers, failure(message, None, Vec::new(), answers, trace));
                }
            },
            Outcome::Text(text) => {
                // The callee of an `await` ended. Its text is a request whose answer is the caller's `const`.
                if let Some((caller, caller_owner, response)) = callers.pop() {
                    let instruction = format!("{text}\n\nThen answer `{caller_owner}.{response}` with the result.");
                    return request(project, &caller, &caller_owner, &response, instruction, answers, trace);
                }
                let instruction = text;
                return StepResponse::Done {
                    version: PROTOCOL_VERSION,
                    instruction,
                    answers,
                    trace,
                };
            }
            Outcome::NeedInput(name) => {
                let Some(input) = sf.function.input(&name) else {
                    return failure(
                        format!("unknown input `{name}`"),
                        None,
                        Vec::new(),
                        answers,
                        trace,
                    );
                };
                // The agent is never asked for a `string` input. The entry's are checked up front, so this
                // only guards a value that did not reach the function.
                if input.ty.is_passed() {
                    return recover(project, req, owners, &callers, failure(missing_input(input), None, Vec::new(), answers, trace));
                }
                let (r#type, options) = type_of(input);
                let key = format!("{owner}.{name}");
                let answer = answer_form(&key, &r#type, &options, None);
                return StepResponse::Question {
                    version: PROTOCOL_VERSION,
                    key,
                    function: current.clone(),
                    name,
                    r#type,
                    options,
                    description: input.description.value.clone(),
                    answer,
                    answers,
                    trace,
                };
            }
            Outcome::Request { instruction, response } => {
                return request(project, &current, &owner, &response, instruction, answers, trace);
            }
        }
    }
    let message = format!("process did not finish in {HOP_LIMIT} steps (reference cycle?)");
    recover(project, req, owners, &callers, failure(message, None, Vec::new(), answers, trace))
}

/// `error`, a failure inside the `await` walks of `callers`, unless one of those calls has a `?? value`: then the run
/// again, with that value as the answer of the innermost such call, so the walk goes on after its `await`.
fn recover(
    project: &Project,
    req: &StepRequest,
    owners: &mut Vec<(String, BTreeMap<String, String>)>,
    callers: &[(String, String, String)],
    error: StepResponse,
) -> StepResponse {
    let caught = callers.iter().rev().find_map(|(function, owner, response)| {
        let value = project.get(function)?.function.fallback(response)?;
        Some((format!("{owner}.{response}"), value.value.clone()))
    });
    let Some((key, value)) = caught else { return error };
    let mut answers = req.answers.clone();
    _ = answers.insert(key, value);
    owners.clear();
    run(project, &StepRequest { answers, ..req.clone() }, owners)
}

/// The function a hand-off or a call goes to, and the values of all its parameters, bound by name from `args`. Every
/// `string` and callback parameter is given. A `boolean` or union parameter that the caller did not pass is asked as a
/// question, until the checker makes passing it required (see `check::MISSING_TYPED_ARG`). A walk (`walk`) checks no
/// format of a passed value. `target` is already qualified: a binding of a linked program gives `@program/path`, and a
/// callback value is the path its caller gave.
fn bind(project: &Project, target: &str, args: Vec<(String, String)>, walk: bool) -> Result<(String, BTreeMap<String, String>), String> {
    let Some(next) = project.get(target) else {
        return Err(format!("unknown function `{target}`"));
    };
    let mut given: BTreeMap<String, String> = args.into_iter().collect();
    let mut bound = BTreeMap::new();
    for input in &next.function.inputs {
        let name = &input.name.value;
        match given.remove(name) {
            Some(value) => {
                if let (InputType::Format(format), false) = (&input.ty, walk) {
                    format.check(name, &value).map_err(|msg| format!("`{target}`: {msg}"))?;
                }
                _ = bound.insert(name.clone(), value);
            }
            // A `string` with a default is filled in when the callee runs (see `eval::run`).
            None if input.ty.is_passed() && input.default.is_none() => {
                return Err(format!("`{target}` is missing argument `{name}`"));
            }
            None => {}
        }
    }
    if let Some(extra) = given.keys().next() {
        return Err(format!("`{target}` has no parameter `{extra}`"));
    }
    Ok((target.to_string(), bound))
}

/// A request for the `const` answer `response` of `function`, after the agent does `instruction`. `owner` is the
/// function with its call scope, as [`scoped`] gives it; the key is `<owner>.<response>`.
fn request(
    project: &Project,
    function: &str,
    owner: &str,
    response: &str,
    instruction: String,
    answers: Answers,
    trace: Vec<String>,
) -> StepResponse {
    let Some(f) = project.get(function).map(|sf| &sf.function) else {
        return failure(format!("unknown function `{function}`"), None, Vec::new(), answers, trace);
    };
    let key = format!("{owner}.{response}");
    let Some(spec) = response_spec(f, &key, response) else {
        return failure(format!("unknown answer `{response}`"), None, Vec::new(), answers, trace);
    };
    StepResponse::Request {
        version: PROTOCOL_VERSION,
        key,
        function: function.to_string(),
        instruction,
        response: spec,
        answers,
        trace,
    }
}

/// The answer spec of the `const` answer `response` of `f`, under the `key` the caller gives. `None` when `f` has no
/// such answer. `rein step` gives the key of the walk; `rein eval` gives `function.response`, since it runs one
/// function. Inside an `await` walk the key carries the call scope, so `rein step` is the source there.
pub fn response_spec(f: &Function, key: &str, response: &str) -> Option<ResponseSpec> {
    let input = f.response(response)?;
    let (r#type, options) = type_of(input);
    let fields = f.answer_struct(response).and_then(|s| s.as_ref().ok()).map(field_specs);
    let answer = answer_form(key, &r#type, &options, fields.as_deref());
    Some(ResponseSpec {
        name: response.to_string(),
        r#type,
        options,
        description: input.description.value.clone(),
        fields,
        answer,
    })
}

fn failure(
    message: impl Into<String>,
    key: Option<String>,
    diagnostics: Vec<StepDiagnostic>,
    answers: Answers,
    trace: Vec<String>,
) -> StepResponse {
    StepResponse::Error {
        version: PROTOCOL_VERSION,
        message: message.into(),
        key,
        diagnostics,
        answers,
        trace,
        reason: None,
        budget: None,
        limit_s: None,
        elapsed_s: None,
    }
}

/// The wire type name and the options of an input.
pub fn type_of(input: &Input) -> (String, Option<Vec<String>>) {
    let options = input
        .ty
        .options()
        .map(|o| o.into_iter().map(str::to_string).collect());
    let name = match &input.ty {
        InputType::Bool => "boolean",
        InputType::Choice(_) => "union",
        InputType::Text => "string",
        InputType::Format(f) => f.json_name(),
        InputType::Callback => "callback",
        InputType::Struct(_) => "struct",
    };
    (name.to_string(), options)
}

fn field_specs(s: &Struct) -> Vec<FieldSpec> {
    s.fields
        .iter()
        .map(|f| {
            let (r#type, options) = type_of(f);
            FieldSpec {
                name: f.name.value.clone(),
                r#type,
                options,
                description: f.description.value.clone(),
                schema: f.ty.json_schema(),
            }
        })
        .collect()
}

/// Errors of every file and of the project, in a fixed order. Warnings are left out. A program is its entry file,
/// so the project-level error (no `main.rein`) counts only when the entry itself is missing.
fn error_diagnostics(project: &Project, entry: &str) -> Vec<StepDiagnostic> {
    let mut out = Vec::new();
    for (name, diags) in project.check() {
        let Some(sf) = project.get(&name) else {
            continue;
        };
        for d in diags.iter().filter(|d| d.severity == Severity::Error) {
            let (line, column) = line_col(&sf.text, d.span.start);
            let file = format!("{name}.rein");
            out.push(StepDiagnostic {
                file,
                line: line + 1,
                column: column + 1,
                message: d.message.clone(),
            });
        }
    }
    let project_errors = if project.get(entry).is_some() { Vec::new() } else { project.project_diagnostics() };
    for d in project_errors {
        let file = "main.rein".to_string();
        out.push(StepDiagnostic {
            file,
            line: 1,
            column: 1,
            message: d.message,
        });
    }
    out
}

/// The key form and answer shape for an answer. A struct answer is one JSON object under its own key, with a value
/// for each field. Any other answer is a bare value: `true` or `false`, or one member of a union.
pub fn answer_form(key: &str, r#type: &str, options: &Option<Vec<String>>, fields: Option<&[FieldSpec]>) -> String {
    if let Some(list) = fields {
        let shape: Vec<String> = list.iter().map(|f| format!("\"{}\": {}", f.name, value_form(&f.r#type, &f.options, true))).collect();
        return format!("answer `{key}` with one JSON object, not one key per field: {{{}}}", shape.join(", "));
    }
    format!("answer `{key}` with a bare value: {}", value_form(r#type, options, false))
}

/// The values a field or answer accepts. `json` writes them as JSON, with quoted text.
fn value_form(r#type: &str, options: &Option<Vec<String>>, json: bool) -> String {
    match options {
        Some(list) if json => list.iter().map(|o| format!("\"{o}\"")).collect::<Vec<_>>().join(" or "),
        Some(list) => format!("one of {}", list.join(", ")),
        None if r#type == "boolean" => "true or false".to_string(),
        None if json => format!("a JSON {}", r#type),
        None => format!("a {} value", r#type),
    }
}

/// Every key the walk from `starts` can answer: each parameter and `const` answer of each function it reaches by
/// hand-off. A key inside a call, such as `main.b>fn.ok`, is not listed.
fn valid_keys(project: &Project, starts: &[String]) -> Vec<String> {
    let mut keys = BTreeSet::new();
    for function in handoff_reach(project, starts.to_vec()).0 {
        let Some(sf) = project.get(&function) else { continue };
        for input in sf.function.inputs.iter().filter(|i| !i.ty.is_passed()) {
            keys.insert(format!("{function}.{}", input.name.value));
        }
        walk_stmts(&sf.function.body, &mut |s| {
            if let Stmt::Request { response, .. } = s {
                keys.insert(format!("{function}.{}", response.name.value));
            }
        });
    }
    keys.into_iter().collect()
}

/// The `(key, message)` of the first answer that names no parameter or answer, or has a bad value.
fn check_answers(project: &Project, req: &StepRequest) -> Result<(), (String, String)> {
    let starts = entry_starts(project, req);
    for (key, raw) in &req.answers {
        let Some((function, input)) = declared(project, &starts, key) else {
            let valid = valid_keys(project, &starts);
            let list = if valid.is_empty() { "this flow asks for no answer".to_string() } else { valid.join(", ") };
            let next = next_key(project, req).map_or(String::new(), |k| format!("the step expects `{k}`; "));
            return Err((key.clone(), format!("unknown key `{key}`; {next}valid keys: {list}")));
        };
        if input.ty.is_text() {
            let message = match input.ty {
                InputType::Format(_) => {
                    format!("`{key}` is a parameter of type `{}`; only a caller passes one", input.ty.ts_type())
                }
                _ => format!("`{key}` is a string parameter; only a template takes one"),
            };
            return Err((key.clone(), message));
        }
        if input.ty == InputType::Callback {
            return Err((key.clone(), format!("`{key}` is a callback; the caller passes it")));
        }
        eval::check_value(function, input, raw).map_err(|message| (key.clone(), message))?;
    }
    Ok(())
}

/// The key the step asks next once every unknown answer is dropped: the key the agent must send. `None` when the
/// step asks nothing or fails.
fn next_key(project: &Project, req: &StepRequest) -> Option<String> {
    // The real run checks the formats of the given inputs before it asks anything. A value it rejects names no key.
    let sf = project.get(&req.entry)?;
    if !req.walk && check_formats(&sf.function, |name| req.inputs.get(name).map(String::as_str)).is_err() {
        return None;
    }
    let mut answers = req.answers.clone();
    let starts = entry_starts(project, req);
    answers.retain(|key, raw| {
        declared(project, &starts, key).is_some_and(|(f, i)| !i.ty.is_passed() && eval::check_value(f, i, raw).is_ok())
    });
    // The real run stops at an unset `string` input with no default, so it asks no key until that input is given.
    if !req.walk && sf.function.passed_inputs().any(|i| i.default.is_none() && !req.inputs.contains_key(&i.name.value)) {
        return None;
    }
    // An unset text input gets a placeholder, as `owners` gives it: the walk asks the same questions for any value.
    let mut inputs = req.inputs.clone();
    for input in sf.function.text_inputs() {
        _ = inputs.entry(input.name.value.clone()).or_insert_with(|| walk_value(input));
    }
    let rest = StepRequest { answers, inputs, walk: true, ..req.clone() };
    match run(project, &rest, &mut Vec::new()) {
        StepResponse::Question { key, .. } | StepResponse::Request { key, .. } => Some(key),
        _ => None,
    }
}

/// The parameter or `const` answer that `key` names. Names have no dots, so the last dot splits the key. A key
/// inside a call, such as `main.b>fn.ok`, names `fn.ok`, and each part before a `>` must name a `const` answer.
fn declared<'a>(project: &'a Project, starts: &[String], key: &str) -> Option<(&'a Function, &'a Input)> {
    let (owner, name) = key.rsplit_once('.')?;
    let f = &project.get(owner_function(project, starts, owner)?)?.function;
    f.input(name).or_else(|| f.response(name)).map(|i| (f, i))
}

/// Where a walk from the request's entry starts: the entry, then the target of each callback input the request gives.
fn entry_starts(project: &Project, req: &StepRequest) -> Vec<String> {
    let mut starts = vec![req.entry.clone()];
    let callbacks = project.get(&req.entry).into_iter().flat_map(|sf| sf.function.inputs.iter()).filter(|i| i.ty == InputType::Callback);
    starts.extend(callbacks.filter_map(|i| project.callback_target(req.inputs.get(&i.name.value)?).ok()));
    starts
}

/// The function that `owner` names, such as `fn` for `main.a>fn`, when each call in it is one a walk from `starts`
/// can make: the first part is a function that the walk reaches through hand-offs, outside any call, and each part
/// before a `>` is `<function>.<const>`, an `await` whose target reaches the next part's function through
/// hand-offs. `None` for any other owner, so its keys are unknown. An owner with no `>` must also be reached by hand-offs.
fn owner_function<'a>(project: &Project, starts: &[String], owner: &'a str) -> Option<&'a str> {
    let (mut reach, passed) = handoff_reach(project, starts.to_vec());
    // The callbacks the walk holds: the entry's callback inputs, and the `@` arguments on its way.
    let mut held: BTreeSet<String> = starts.iter().skip(1).cloned().collect();
    held.extend(passed);
    let mut parts = owner.split(CALL).peekable();
    while let Some(part) = parts.next() {
        let last = parts.peek().is_none();
        let function = bare_function(if last { part } else { part.rsplit_once('.')?.0 });
        if !reach.contains(function) {
            return None;
        }
        if last {
            return Some(function);
        }
        (reach, held) = call_reach(project, function, part.rsplit_once('.')?.1, &held)?;
    }
    None
}

/// The functions a walk can be in during the call `<function>.<name>`, and the callbacks it holds there. The walk is in
/// the target of that `await`, in the `@` arguments it passes, and in each function these reach through hand-offs. A
/// callback passed by name, such as `then=then`, is one the caller `held`, so each held callback is reached too.
/// `None` when `name` is not an `await` of a function.
fn call_reach(
    project: &Project,
    function: &str,
    name: &str,
    held: &BTreeSet<String>,
) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
    let f = &project.get(function)?.function;
    let mut awaited = None;
    walk_stmts(&f.body, &mut |s| {
        if let Stmt::Request { response, awaited: Awaited::Call(value), .. } = s {
            if response.name.value == name {
                awaited = awaited.or(Some(value));
            }
        }
    });
    let value = awaited?;
    let args: Vec<String> = arg_keys(value).into_iter().filter_map(|k| follow(project, function, k)).collect();
    let mut starts = vec![follow(project, function, ref_key(value)?)?];
    starts.extend(args.iter().cloned());
    starts.extend(held.iter().cloned());
    let (reach, passed) = handoff_reach(project, starts);
    let mut callbacks = held.clone();
    callbacks.extend(args);
    callbacks.extend(passed);
    Some((reach, callbacks))
}

/// `starts`, and each function they reach through hand-offs (returns, not awaits), and the `@` arguments those
/// returned calls pass on. A returned call passes its `@` arguments on, so a callback the caller gave is reached too.
fn handoff_reach(project: &Project, starts: Vec<String>) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut queue = starts;
    let mut seen = BTreeSet::new();
    let mut passed = BTreeSet::new();
    while let Some(g) = queue.pop() {
        if !seen.insert(g.clone()) {
            continue;
        }
        let Some(sf) = project.get(&g) else { continue };
        walk_stmts(&sf.function.body, &mut |s| {
            if let Stmt::Return(r) = s {
                let args: Vec<String> = arg_keys(&r.value).into_iter().filter_map(|k| follow(project, &g, k)).collect();
                queue.extend(ref_key(&r.value).into_iter().filter_map(|k| follow(project, &g, k)));
                queue.extend(args.iter().cloned());
                passed.extend(args);
            }
        });
    }
    (seen, passed)
}

/// The reference key a returned or awaited value names, such as `./x` or `program/fn`. `None` for text.
fn ref_key(v: &ReturnValue) -> Option<&str> {
    match v {
        ReturnValue::Ref(r) => Some(&r.value),
        ReturnValue::Call(c) => Some(c.callee.key()),
        ReturnValue::Text(_) | ReturnValue::Template(_) | ReturnValue::Callback(_) => None,
    }
}

/// The reference keys passed as `@` arguments of a call, such as `./after` in `then=@./after`. Empty for other values.
fn arg_keys(v: &ReturnValue) -> Vec<&str> {
    let ReturnValue::Call(c) = v else { return Vec::new() };
    c.args.iter().filter_map(|a| if let Value::Ref(r) = &a.value { Some(r.value.as_str()) } else { None }).collect()
}

/// The function that the reference `key`, written in `from`, runs, named as the walk names it. `None` for a
/// template or a reference that does not resolve.
fn follow(project: &Project, from: &str, key: &str) -> Option<String> {
    match project.bindings(from).get(key)? {
        Binding::Function(path) => Some(project.qualify(from, path)),
        _ => None,
    }
}

/// Separates the caller's answer key from the callee in the key of a call with return: `main.b>fn.ok`.
pub const CALL: char = '>';

/// `function` inside the call `scope`: `main.b>fn`, or `fn` at the top, where `scope` is empty.
fn scoped(scope: &str, function: &str) -> String {
    if scope.is_empty() {
        function.to_string()
    } else {
        format!("{scope}{CALL}{function}")
    }
}

/// The function and the name an answer key names, without its call scope: `main.b>fn.ok` gives `("fn", "ok")`.
pub fn key_parts(key: &str) -> Option<(&str, &str)> {
    let (owner, name) = key.rsplit_once('.')?;
    Some((bare_function(owner.rsplit_once(CALL).map_or(owner, |(_, f)| f)), name))
}

/// The function part of an owner: `fn` for `fn#2`, the visit that a later entry of `fn` in one call gets.
fn bare_function(owner: &str) -> &str {
    owner.rsplit_once('#').filter(|(_, n)| n.parse::<usize>().is_ok()).map_or(owner, |(f, _)| f)
}

/// The owner part of an answer key for one visit of `function` in a call: `fn` on the first visit, then `fn#2`,
/// `fn#3`, and so on. So a cycle, such as a callback back into its caller, asks its questions again.
fn visit_key(function: &str, count: &mut usize) -> String {
    *count += 1;
    match *count {
        1 => function.to_string(),
        n => format!("{function}#{n}"),
    }
}

/// The entry callbacks, each replaced by the qualified path of the function it names.
fn entry_values(project: &Project, entry: &Function, given: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
    let mut values = given.clone();
    for input in entry.inputs.iter().filter(|i| i.ty == InputType::Callback) {
        let name = input.name.value.clone();
        let raw = values.get(&name).cloned().unwrap_or_default();
        match project.callback_target(&raw) {
            Ok(target) => values.insert(name, target),
            Err(m) => return Err(format!("input `{name}` is not valid; {m}")),
        };
    }
    Ok(values)
}

/// The input's description in parentheses, which tells the agent what value to give. Empty when there is none.
fn described(input: &Input) -> String {
    match input.description.value.as_str() {
        "" => String::new(),
        text => format!(" ({text})"),
    }
}

/// The error for a `string` input that was not given. Its description follows, so the agent knows what to give.
fn missing_input(input: &Input) -> String {
    let name = &input.name.value;
    format!("missing input `{name}`{}; give it with --input {name}=<value> (CLI), or as \"inputs\": {{\"{name}\": \"<value>\"}} (MCP, --stdin)", described(input))
}

/// The error for two or more `string` inputs that are not given, all in one list. Each name has its description.
fn missing_inputs(inputs: &[&Input]) -> String {
    let list = inputs.iter().map(|i| format!("`{}`{}", i.name.value, described(i))).collect::<Vec<_>>().join(", ");
    let flags = inputs.iter().map(|i| format!("--input {}=<value>", i.name.value)).collect::<Vec<_>>().join(" ");
    let pairs = inputs.iter().map(|i| format!("\"{}\": \"<value>\"", i.name.value)).collect::<Vec<_>>().join(", ");
    format!("missing inputs {list}; give them with {flags} (CLI), or as \"inputs\": {{{pairs}}} (MCP, --stdin)")
}

/// The entry's `string` and callback inputs must all be given. A string-literal union input may be given too, as one
/// of its members; one not given is asked. No other name may be given. Checked before the flow runs. A walk (`walk`)
/// checks no format of a given value.
fn check_entry_inputs(entry: &Function, given: &BTreeMap<String, String>, walk: bool) -> Result<(), String> {
    for (name, value) in given {
        match entry.input(name) {
            Some(input) if input.ty.is_passed() => {}
            Some(input) if matches!(input.ty, InputType::Choice(_)) => eval::check_value(entry, input, value)?,
            _ => return Err(format!("unknown input `{name}`")),
        }
    }
    let missing: Vec<&Input> =
        entry.passed_inputs().filter(|i| !given.contains_key(&i.name.value) && i.default.is_none()).collect();
    match missing.as_slice() {
        [] => {}
        [input] => return Err(missing_input(input)),
        _ => return Err(missing_inputs(&missing)),
    }
    if !walk {
        check_formats(entry, |name| given.get(name).map(String::as_str))?;
    }
    Ok(())
}

/// Checks each format input of `entry` that `value_of` gives a value to against its format. A name with no
/// value is skipped. `rein step` and `rein eval` both check their `string` inputs with it.
pub fn check_formats<'a>(entry: &Function, value_of: impl Fn(&str) -> Option<&'a str>) -> Result<(), String> {
    for input in entry.text_inputs() {
        if let (InputType::Format(format), Some(value)) = (&input.ty, value_of(&input.name.value)) {
            format.check(&input.name.value, value)?;
        }
    }
    Ok(())
}

/// The answers that belong to `function`, keyed by the bare name the evaluator uses.
pub(crate) fn inputs_of(function: &str, answers: &Answers) -> HashMap<String, String> {
    answers
        .iter()
        .filter_map(|(key, raw)| {
            let (owner, name) = key.rsplit_once('.')?;
            (owner == function).then(|| (name.to_string(), raw.clone()))
        })
        .collect()
}

impl StepResponse {
    /// The key this step waits on. `None` when the run ended or failed.
    pub fn asked(&self) -> Option<&str> {
        match self {
            StepResponse::Question { key, .. } | StepResponse::Request { key, .. } => Some(key),
            _ => None,
        }
    }

    /// True for an error whose `reason` is `timeout`: a budget passed, not a failure of the program.
    pub fn is_timeout(&self) -> bool {
        matches!(self, StepResponse::Error { reason: Some(r), .. } if r == TIMEOUT_REASON)
    }
}

/// A response for a request that cannot be stepped, such as bad JSON. It carries no answers.
pub fn invalid_request(message: impl Into<String>) -> StepResponse {
    StepResponse::Error {
        version: PROTOCOL_VERSION,
        message: message.into(),
        key: None,
        diagnostics: Vec::new(),
        answers: Answers::new(),
        trace: Vec::new(),
        reason: None,
        budget: None,
        limit_s: None,
        elapsed_s: None,
    }
}

#[cfg(test)]
#[path = "step_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "step_callback_tests.rs"]
mod callback_tests;

#[cfg(test)]
#[path = "step_fallback_tests.rs"]
mod fallback_tests;
