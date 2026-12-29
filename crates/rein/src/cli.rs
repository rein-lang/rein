//! Command bodies for `check`, `eval`, `step` and `describe`. The live `rein run` is in `live_run`. `rein graph` is in `graph`.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rein_core::ast::{Function, Input, InputType};
use rein_core::clock::{self, Clock};
use rein_core::deprecation::IMPORT_REMOVAL_DATE;
use rein_core::diagnostic::{line_col, Diagnostic, Severity};
use rein_core::eval::{self, Outcome};
use rein_core::project::{Project, ENTRY};

use crate::run_log;
use crate::scopes;
use rein_core::step::{check_formats, invalid_request, response_spec, step as step_flow, StepRequest, StepResponse, PROTOCOL_VERSION};
use serde_json::{json, Value};

const OK: u8 = 0;
const FAILED: u8 = 1;
const NEED_INPUT: u8 = 2;
const REQUEST: u8 = 3;
/// A run budget passed. 124 is the exit code of GNU `timeout(1)`, which shells and CI read as a timeout.
pub(crate) const TIMEOUT: u8 = 124;

/// One printed diagnostic line, kept with its sort keys.
struct Row {
    file: String,
    start: usize,
    severity: Severity,
    line: String,
    /// A deprecation warning, see `Diagnostic::is_deprecated`.
    deprecated: bool,
}

pub fn check(given: &Path, deny_deprecated: bool) -> u8 {
    if !given.exists() {
        return fail(false, &format!("no such file or directory: {}", given.display()));
    }
    if given.is_file() && given.extension().and_then(|e| e.to_str()) != Some("rein") {
        return fail(false, &format!("not a .rein file: {}", given.display()));
    }
    let programs = match installed_programs(given) {
        Ok(programs) => programs,
        Err(e) => return fail(false, &e.to_string()),
    };
    if programs.is_empty() {
        return check_one(given, deny_deprecated);
    }
    // A folder of installed programs: check each one, so a caller is checked against its installed callees.
    let mut code = OK;
    for dir in &programs {
        println!("== {}", dir.display());
        if check_one(dir, deny_deprecated) != OK {
            code = FAILED;
        }
    }
    code
}

/// A folder that `check` could not read. Its `Display` is the one text the user sees for it.
#[derive(Debug)]
struct ReadFailure {
    path: PathBuf,
    source: io::Error,
}

impl fmt::Display for ReadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot read {}: {}", self.path.display(), self.source)
    }
}

/// The entries of `dir`. An error names the folder it failed on.
fn entries(dir: &Path) -> Result<Vec<PathBuf>, ReadFailure> {
    let failed = |source| ReadFailure { path: dir.to_path_buf(), source };
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(failed)? {
        out.push(entry.map_err(failed)?.path());
    }
    Ok(out)
}

/// Whether `p` is a folder. A missing path is not a folder. Any other stat error is an error.
fn is_folder(p: &Path) -> Result<bool, ReadFailure> {
    match fs::metadata(p) {
        Ok(m) => Ok(m.is_dir()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(ReadFailure { path: p.to_path_buf(), source }),
    }
}

/// Whether `d` holds a `main.rein`. A stat error is an error, not "no".
fn has_main(d: &Path) -> Result<bool, ReadFailure> {
    let main = d.join("main.rein");
    match fs::metadata(&main) {
        Ok(m) => Ok(m.is_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(ReadFailure { path: main, source }),
    }
}

/// The child folders of `dir`. Files are skipped, a child that cannot be stat'ed is an error.
fn folders(dir: &Path) -> Result<Vec<PathBuf>, ReadFailure> {
    let mut out = Vec::new();
    for path in entries(dir)? {
        if is_folder(&path)? {
            out.push(path);
        }
    }
    Ok(out)
}

/// The installed programs in `dir`, when `dir` has no `main.rein` of its own: each child folder with a
/// `main.rein`, and each such child of an `@scope` folder, sorted. Empty for any other path.
/// A folder that cannot be read is an error, not an empty list.
fn installed_programs(dir: &Path) -> Result<Vec<PathBuf>, ReadFailure> {
    if !is_folder(dir)? || has_main(dir)? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for path in folders(dir)? {
        let scoped = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('@'));
        if !scoped {
            if has_main(&path)? {
                out.push(path);
            }
            continue;
        }
        for inner in folders(&path)? {
            if has_main(&inner)? {
                out.push(inner);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Checks the project that holds `given`: its rows, then the counts.
fn check_one(given: &Path, deny_deprecated: bool) -> u8 {
    let scope = absolute(given);
    let root = Project::find_root(&scope);
    let project = match scopes::load_linked(&root) {
        Ok(p) => p,
        Err(e) => return fail(false, &format!("cannot read {}: {e}", root.display())),
    };
    let mut rows = rows(&project, &scope, deny_deprecated);
    rows.extend(branch_row(&project, &scope));
    sort_rows(&mut rows);
    let errors = rows.iter().filter(|r| r.severity == Severity::Error).count();
    let warnings = rows.len() - errors;
    let deprecated = rows.iter().filter(|r| r.deprecated).count();
    for r in &rows {
        println!("{}", r.line);
    }
    eprintln!("{errors} errors, {warnings} warnings");
    if deprecated > 0 {
        eprintln!("{deprecated} deprecated imports and references; they become errors on {IMPORT_REMOVAL_DATE}");
    }
    if errors > 0 {
        FAILED
    } else {
        OK
    }
}

pub fn eval(function: &str, root: Option<PathBuf>, sets: &[String], json: bool) -> u8 {
    let project = match load(root) {
        Ok(p) => p,
        Err(msg) => return fail(json, &msg),
    };
    let Some(sf) = project.get(function) else {
        return fail(json, &unknown_function(&project, function));
    };
    let errors: Vec<Row> = rows(&project, &sf.path, false)
        .into_iter()
        .filter(|r| r.severity == Severity::Error)
        .collect();
    if !errors.is_empty() {
        let message = format!("`{function}` has {} error(s); run `rein check` and fix them", errors.len());
        if json {
            let diagnostics: Vec<&str> = errors.iter().map(|r| r.line.as_str()).collect();
            print_json(json!({"kind": "error", "message": message, "diagnostics": diagnostics}));
        } else {
            for r in &errors {
                println!("{}", r.line);
            }
            eprintln!("error: {message}");
        }
        return FAILED;
    }
    let inputs = match parse_sets(sets) {
        Ok(i) => i,
        Err(msg) => return fail(json, &msg),
    };
    if let Err(msg) = check_formats(&sf.function, |name| inputs.get(name).map(String::as_str)) {
        return fail(json, &msg);
    }
    let bindings = project.bindings(function);
    match eval::run(&sf.function, &inputs, &bindings, false) {
        Err(msg) => fail(json, &msg),
        Ok(Outcome::Request { instruction, response }) => request(function, &sf.function, &instruction, &response, json),
        Ok(Outcome::Text(value)) => {
            if json {
                print_json(json!({"kind": "text", "value": value}));
            } else {
                println!("{value}");
            }
            OK
        }
        Ok(Outcome::Ref { target, .. }) => show_ref(&project, &target, json),
        Ok(Outcome::NeedInput(name)) => need_input(&sf.function, &name, json),
        Ok(Outcome::Call { target, response, .. }) => {
            let instruction = format!("Run `{target}` to its end. Its final instruction is the result.");
            request(function, &sf.function, &instruction, &response, json)
        }
    }
}

/// Steps the whole flow once. The request comes from flags, or from stdin as JSON. This is only an adapter:
/// `rein_core::step::step` decides everything. A flow name, from `--flow` or the stdin `flow` field, is
/// resolved through the scoped `rein/` folders.
/// The arguments of `rein step`, as the command line gives them.
pub struct StepArgs {
    pub entry: Option<String>,
    pub root: Option<PathBuf>,
    pub flow: Option<String>,
    pub answers: Vec<String>,
    pub inputs: Vec<String>,
    pub from_stdin: bool,
    /// The run budget of `--timeout`. It starts the clock of a first call only.
    pub timeout: Option<String>,
    /// The clock of the last reply, as JSON, from `--clock`. Without it a call with answers has no run budget.
    pub clock: Option<String>,
    pub json: bool,
}

pub fn step(args: StepArgs) -> u8 {
    let StepArgs { entry, root, flow, answers, inputs, from_stdin, timeout, clock, json } = args;
    let (answers, inputs) = (answers.as_slice(), inputs.as_slice());
    let built = build_timed_request(entry, answers, inputs, from_stdin).and_then(|(request, given)| {
        let flagged = clock.as_deref().map(|text| serde_json::from_str::<Clock>(text).map_err(|e| format!("invalid --clock: {e}"))).transpose()?;
        Ok((request, given.or(flagged)))
    });
    let flow = flow.or_else(|| built.as_ref().ok().and_then(|(r, _)| r.flow.clone()));
    let program = flow.clone().or_else(|| root.as_ref().map(|r| r.display().to_string()));
    let (request, response, clock) = match built {
        Err(message) => (empty_request(), invalid_request(split_json_message(message, answers)), Clock::default()),
        Ok((mut request, given)) => {
            // A step that fails before it runs keeps the caller's clock, so the caller still sends it back.
            let kept = given.clone().unwrap_or_default();
            match load_flow(root, flow) {
                Ok((mut project, entry)) => {
                    // A callback input such as `then=@program` may name a program the source does not name.
                    let named = request.inputs.values().filter_map(|v| v.strip_prefix('@')).filter(|v| !v.starts_with('.'));
                    let names = named.map(|v| v.split('/').next().unwrap_or_default().to_string()).collect();
                    project.link_program_names(names, &scopes::find, &[]);
                    if request.entry == ENTRY {
                        request.entry = entry;
                    }
                    match timed_step(&project, &request, given, timeout.as_deref()) {
                        Ok((response, clock)) => (request, response, clock),
                        Err(message) => (request, invalid_request(message), kept),
                    }
                }
                Err(message) => (request, invalid_request(split_json_message(message, answers)), kept),
            }
        }
    };
    run_log::step(&request, program.as_deref(), &response);
    if response.is_timeout() {
        // A stateless call has no run id, so the event names the program.
        run_log::Log::process("run").timeout(program.as_deref().unwrap_or_default(), &response);
    }
    let as_json = json || from_stdin;
    if as_json {
        // Every JSON step carries its clock, so the caller sends it back with its next answers.
        let mut value = serde_json::to_value(&response).unwrap_or_default();
        value["clock"] = serde_json::to_value(&clock).unwrap_or_default();
        println!("{value}");
    } else {
        print_step(&response, as_json);
        // The clock as JSON, for `--clock` on the next call.
        println!("clock: {}", serde_json::to_string(&clock).unwrap_or_default());
    }
    step_exit_code(&response)
}

/// One stateless step with its budgets. The clock is the caller's, sent back with its answers. A first call (no clock,
/// no answers) starts one now, with the run budget of `--timeout`, else `REIN_TIMEOUT`, else `main`'s `@timeout`. A
/// call with answers and no clock has no limit, as a run from before clocks has none. The budgets bind the step.
/// Only saved runs (`rein start` and `rein answer`) enforce budgets that the caller cannot drop, so programs should use saved runs.
fn timed_step(project: &Project, request: &StepRequest, given: Option<Clock>, flag: Option<&str>) -> Result<(StepResponse, Clock), String> {
    let now = now_ms();
    let env = std::env::var("REIN_TIMEOUT").ok();
    let mut clock = match given {
        Some(clock) => clock,
        None if request.answers.is_empty() => Clock::start(now, clock::run_limit(project, &request.entry, flag, env.as_deref())?),
        None => Clock::default(),
    };
    let label = format!("program {}", request.entry);
    // An answer that comes after the run budget passed is not taken, as a saved run does not take it.
    let response = match clock::late_answer(&clock, &request.answers, &label, now) {
        Some(late) => late,
        None => step_flow(project, request),
    };
    let response = clock::enforce(project, &request.entry, &request.answers, &response, &mut clock, &label, now).unwrap_or(response);
    // The key the run waits on, kept across a timeout or a failed call, so a late answer for it is refused next time.
    match &response {
        StepResponse::Done { .. } => {
            clock.asked = None;
            clock.asked_budget = None;
        }
        other if !other.is_timeout() => {
            if let Some(key) = other.asked() {
                clock.asked = Some(key.to_string());
                let budget = clock::ask_budget(project, &request.entry, &request.answers, other, &mut clock, now);
                clock.asked_budget = budget;
            }
        }
        _ => {}
    }
    Ok((response, clock))
}

/// The wall-clock time in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The exit code of `rein step`. A question or a request is a normal next step, so it exits 0; `rein run` and saved
/// runs keep `exit_code`, which says what they wait for.
fn step_exit_code(response: &StepResponse) -> u8 {
    match response {
        StepResponse::Question { .. } | StepResponse::Request { .. } => OK,
        _ => exit_code(response),
    }
}

/// The request that a failed `rein step` logs, when the request itself could not be read.
fn empty_request() -> StepRequest {
    StepRequest { version: PROTOCOL_VERSION, entry: ENTRY.to_string(), answers: Default::default(), flow: None, inputs: Default::default(), walk: false }
}

/// The project and its entry function for `--root DIR`, a program name or `.rein` path, or the nearest root from
/// here. A root's entry is `entry` in `rein.json`, else `main`, as `rein check` uses it. A name's entry comes from
/// the program manifest. A file's entry is its name.
pub(crate) fn load_flow(root: Option<PathBuf>, flow: Option<String>) -> Result<(Project, String), String> {
    match (root, flow) {
        (Some(_), Some(_)) => Err("--flow and --root are mutually exclusive".to_string()),
        (None, Some(name)) => {
            let (root, entry) = scopes::locate(&name)?;
            Ok((load(Some(root))?, entry))
        }
        (root, None) => {
            let project = load(root)?;
            let entry = project.entry().to_string();
            Ok((project, entry))
        }
    }
}

/// The exit code of a step response (spec section 11).
pub(crate) fn exit_code(response: &StepResponse) -> u8 {
    match response {
        StepResponse::Done { .. } => OK,
        StepResponse::Question { .. } => NEED_INPUT,
        StepResponse::Request { .. } => REQUEST,
        StepResponse::Error { .. } if response.is_timeout() => TIMEOUT,
        StepResponse::Error { .. } => FAILED,
    }
}

/// The `--input name=value` flags as a map. A name given twice is an error.
pub(crate) fn parse_inputs(inputs: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut given = BTreeMap::new();
    for i in inputs {
        let (name, value) = i.split_once('=').ok_or_else(|| format!("invalid --input `{i}`; expected name=value"))?;
        if given.insert(name.to_string(), value.to_string()).is_some() {
            return Err(format!("input `{name}` set twice"));
        }
    }
    Ok(given)
}

/// The fix for a JSON answer that the shell split at its spaces.
pub(crate) const SPLIT_JSON_HINT: &str = "quote the whole key=value for a JSON answer, such as --answer 'main.pick={\"pr\":\"x\"}', or send a long answer with --stdin";

/// True when a `key=value` item holds a JSON object that does not parse. A shell leaves that when it splits the object at its spaces.
pub(crate) fn has_split_json<S: AsRef<str>>(items: &[S]) -> bool {
    items.iter().any(|item| {
        item.as_ref()
            .split_once('=')
            .is_some_and(|(_, value)| value.starts_with('{') && serde_json::from_str::<serde_json::Value>(value).is_err())
    })
}

/// `message`, with the quoting fix added when a split JSON answer is among `answers`.
pub(crate) fn split_json_message(message: String, answers: &[String]) -> String {
    if has_split_json(answers) {
        format!("{message}; {SPLIT_JSON_HINT}")
    } else {
        message
    }
}

/// The request from stdin (JSON, all of it) or from `--entry` and `--answer key=value` flags.
pub(crate) fn build_request(entry: Option<String>, answers: &[String], inputs: &[String], from_stdin: bool) -> Result<StepRequest, String> {
    build_timed_request(entry, answers, inputs, from_stdin).map(|(request, _)| request)
}

/// [`build_request`], and the `clock` the stdin request carries, which the request itself does not hold.
pub(crate) fn build_timed_request(
    entry: Option<String>,
    answers: &[String],
    inputs: &[String],
    from_stdin: bool,
) -> Result<(StepRequest, Option<Clock>), String> {
    if from_stdin {
        if entry.is_some() || !answers.is_empty() || !inputs.is_empty() {
            return Err("--stdin reads the whole request; do not combine it with --entry, --answer or --input".into());
        }
        let text = io::read_to_string(io::stdin()).map_err(|e| format!("cannot read stdin: {e}"))?;
        let mut value: Value = serde_json::from_str(&text).map_err(|e| format!("invalid request JSON: {e}"))?;
        let clock = match value.as_object_mut().and_then(|o| o.remove("clock")) {
            Some(clock) => Some(serde_json::from_value::<Clock>(clock).map_err(|e| format!("invalid clock: {e}"))?),
            None => None,
        };
        let request = serde_json::from_value(value).map_err(|e| format!("invalid request JSON: {e}"))?;
        return Ok((request, clock));
    }
    let mut map = BTreeMap::new();
    for a in answers {
        let (key, value) = a.split_once('=').ok_or_else(|| format!("invalid --answer `{a}`; expected key=value"))?;
        if map.insert(key.to_string(), value.to_string()).is_some() {
            return Err(format!("answer `{key}` given twice"));
        }
    }
    let given = parse_inputs(inputs)?;
    let request = StepRequest {
        version: PROTOCOL_VERSION,
        entry: entry.unwrap_or_else(|| ENTRY.to_string()),
        answers: map,
        flow: None,
        inputs: given,
        walk: false,
    };
    Ok((request, None))
}

pub(crate) fn flow_json(f: &rein_core::flows::Flow) -> Value {
    json!({
        "name": f.name,
        "scope": f.scope.label(),
        "path": f.root.display().to_string(),
        "description": f.description,
        "version": f.version,
        "entry": f.entry,
        "shadowed": f.shadowed_by.is_some(),
        "shadowed_by": f.shadowed_by.map(rein_core::flows::Scope::label),
    })
}

/// `rein agent-context`: the block for an agent's context. Prints nothing when no flow is visible.
pub fn agent_context(as_json: bool) -> u8 {
    let found = scopes::discover_here();
    let text = rein_core::flows::agent_context(&found);
    if text.is_empty() {
        return OK;
    }
    if as_json {
        let visible: Vec<Value> = found.iter().filter(|f| f.shadowed_by.is_none()).map(flow_json).collect();
        print_json(json!({"flows": visible, "text": text}));
    } else {
        println!("{text}");
    }
    OK
}

pub(crate) fn print_step(response: &StepResponse, as_json: bool) {
    if as_json {
        println!("{}", serde_json::to_string(response).unwrap_or_default());
        return;
    }
    match response {
        StepResponse::Question { key, r#type, options, description, answer, answers, trace, .. } => {
            println!("question: {key}: {} - {description}", shown_type(r#type, options));
            println!("{answer}");
            println!("hint: rerun with --answer {}", shell_word(&format!("{key}=<value>")));
            print_answers(answers);
            println!("trace: {}", trace.join(" -> "));
        }
        StepResponse::Request { key, instruction, response, answers, trace, .. } => {
            println!("request: {instruction}");
            println!("then answer: {key}: {} - {}", shown_type(&response.r#type, &response.options), response.description);
            println!("{}", response.answer);
            let fields = response.fields.as_deref().unwrap_or_default();
            for line in field_lines(fields) {
                println!("{line}");
            }
            if fields.is_empty() {
                println!("hint: rerun with --answer {}", shell_word(&format!("{key}=<value>")));
            } else {
                let shape: Vec<String> = fields.iter().map(|f| format!("\"{}\":...", f.name)).collect();
                println!("hint: rerun with --answer {}", shell_word(&format!("{key}={{{}}}", shape.join(","))));
            }
            print_answers(answers);
            println!("trace: {}", trace.join(" -> "));
        }
        StepResponse::Done { instruction, answers, trace, .. } => {
            println!("{instruction}");
            print_answers(answers);
            println!("trace: {}", trace.join(" -> "));
        }
        StepResponse::Error { message, diagnostics, .. } => {
            for d in diagnostics {
                println!("{}:{}:{}: error: {}", d.file, d.line, d.column, d.message);
            }
            if response.is_timeout() {
                eprintln!("timeout: {message}");
            } else {
                eprintln!("error: {message}");
            }
        }
    }
}

/// The answers so far, as `--answer` flags to repeat. Nothing is printed when there are none.
fn print_answers(answers: &BTreeMap<String, String>) {
    if answers.is_empty() {
        return;
    }
    // A key such as `main.b>fn.ok` or a JSON struct value breaks an unquoted shell array, so each flag is quoted.
    let flags: Vec<String> = answers.iter().map(|(k, v)| format!("--answer {}", shell_word(&format!("{k}={v}")))).collect();
    println!("answers: {}", flags.join(" "));
}

/// `text` as one shell word: bare when every character is plain, else single-quoted.
pub(crate) fn shell_word(text: &str) -> String {
    let plain = !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=,:@+%".contains(c));
    if plain {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// One indented line per field of a struct answer: `  name: type - description`.
pub(crate) fn field_lines(fields: &[rein_core::step::FieldSpec]) -> Vec<String> {
    fields.iter().map(|f| format!("  {}: {} - {}", f.name, shown_type(&f.r#type, &f.options), f.description)).collect()
}

/// The type as TypeScript writes it: `boolean`, or the union such as `"green" | "red"`.
pub(crate) fn shown_type(kind: &str, options: &Option<Vec<String>>) -> String {
    match options {
        Some(list) => list.iter().map(|o| format!("\"{o}\"")).collect::<Vec<_>>().join(" | "),
        None => kind.to_string(),
    }
}

pub fn describe(function: &str, root: Option<PathBuf>) -> u8 {
    let root = root.unwrap_or_else(|| Project::find_root(Path::new(".")));
    // Without a main.rein, the loader reads every file under the folder, which can take minutes. Stop here.
    if !root.join("main.rein").is_file() {
        return fail(false, &format!("no main.rein in {} or above; run from a project folder or pass --root", root.display()));
    }
    let project = match load(Some(root)) {
        Ok(p) => p,
        Err(msg) => return fail(false, &msg),
    };
    let Some(sf) = project.get(function) else {
        return fail(false, &unknown_function(&project, function));
    };
    let schema = json!({
        "name": function,
        "description": description(&sf.function),
        "inputs": inputs_json(&sf.function),
    });
    println!("{}", serde_json::to_string_pretty(&schema).unwrap_or_default());
    OK
}

/// Error text for a function name that is not in the project. A missing `main` gets the project error.
fn unknown_function(project: &Project, function: &str) -> String {
    match project.project_diagnostics().first() {
        Some(d) if function == ENTRY => d.message.clone(),
        _ => format!("unknown function `{function}`"),
    }
}

/// Description text of a function, or empty when it has none.
pub fn description(f: &Function) -> String {
    f.description.as_ref().map_or_else(String::new, |d| d.value.clone())
}

fn load(root: Option<PathBuf>) -> Result<Project, String> {
    let root = root.unwrap_or_else(|| Project::find_root(Path::new(".")));
    scopes::load_linked(&root).map_err(|e| format!("cannot read {}: {e}", root.display()))
}

/// Diagnostics under `scope`: one file, one directory, or the whole project. Sorted by file then position.
/// Project-level diagnostics (such as a missing `main.rein`) show only when `scope` is the project root.
/// With `deny_deprecated`, each deprecation is an error.
fn rows(project: &Project, scope: &Path, deny_deprecated: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for (name, diags) in project.check() {
        let Some(sf) = project.get(&name) else { continue };
        if !sf.path.starts_with(scope) {
            continue;
        }
        let file = display_path(&sf.path);
        for d in diags {
            let (line, col) = line_col(&sf.text, d.span.start);
            rows.push(row(&file, line, col, &deny(d, deny_deprecated)));
        }
    }
    if scope == project.root {
        let file = display_path(&project.marker_path());
        rows.extend(project.project_diagnostics().iter().map(|d| row(&file, 0, 0, d)));
    }
    // A bad manifest applies to every file, so it shows for any scope.
    let manifest = display_path(&project.root.join(rein_core::flows::MANIFEST));
    rows.extend(project.manifest_diagnostics().iter().map(|d| row(&manifest, 0, 0, d)));
    sort_rows(&mut rows);
    rows
}

/// Rows print in the order of their file, then of their place in it.
fn sort_rows(rows: &mut [Row]) {
    rows.sort_by(|a, b| (&a.file, a.start).cmp(&(&b.file, b.start)));
}

/// The row for a program with too many branches, when `scope` holds its entry. An entry that has no file does not
/// hide it: the row is then on `main.rein`. Only `rein check` shows it: the program still runs.
fn branch_row(project: &Project, scope: &Path) -> Option<Row> {
    let entry = project.get(project.entry());
    let path = entry.map_or_else(|| project.marker_path(), |sf| sf.path.clone());
    let d = project.branch_diagnostic().filter(|_| path.starts_with(scope))?;
    let (line, col) = entry.map_or((0, 0), |sf| line_col(&sf.text, d.span.start));
    Some(row(&display_path(&path), line, col, &d))
}

/// The diagnostic with a deprecation made an error, when `deny` is set. Other diagnostics stay as they are.
fn deny(d: Diagnostic, deny: bool) -> Diagnostic {
    if deny && d.is_deprecated() {
        Diagnostic { severity: Severity::Error, ..d }
    } else {
        d
    }
}

/// One printed row. `line` and `col` are 0-based. `deprecated` is read before a deny changes the severity.
fn row(file: &str, line: usize, col: usize, d: &Diagnostic) -> Row {
    let label = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    };
    let code = d.code.map(|c| format!(" [{c}]")).unwrap_or_default();
    Row {
        line: format!("{file}:{}:{}: {label}: {}{code}", line + 1, col + 1, d.message),
        start: d.span.start,
        severity: d.severity,
        file: file.to_string(),
        deprecated: d.is_deprecated(),
    }
}

/// The path made absolute, without resolving symlinks. Project lookup and file matching use it.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Path relative to the working directory when it lies under it.
fn display_path(path: &Path) -> String {
    let cwd = fs::canonicalize(".").unwrap_or_else(|_| PathBuf::from("."));
    path.strip_prefix(&cwd).unwrap_or(path).display().to_string()
}

fn parse_sets(sets: &[String]) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    for s in sets {
        let (k, v) = s.split_once('=').ok_or_else(|| format!("invalid --set `{s}`; expected name=value"))?;
        if out.insert(k.to_string(), v.to_string()).is_some() {
            return Err(format!("input `{k}` set twice"));
        }
    }
    Ok(out)
}

fn show_ref(project: &Project, target: &str, json: bool) -> u8 {
    let Some(t) = project.get(target) else {
        return fail(json, &format!("unknown function `@{target}`"));
    };
    let desc = description(&t.function);
    if json {
        print_json(json!({
            "kind": "ref",
            "function": target,
            "description": desc,
            "inputs": inputs_json(&t.function),
        }));
    } else {
        println!("next: {target}");
        println!("  {desc}");
        for input in &t.function.inputs {
            println!("  {}", input_line(input));
        }
    }
    OK
}

fn need_input(f: &Function, name: &str, json: bool) -> u8 {
    let Some(input) = f.input(name) else {
        return fail(json, &format!("unknown input `{name}`"));
    };
    if json {
        print_json(json!({"kind": "need_input", "input": input_json(input)}));
    } else {
        println!("need input {}", input_line(input));
        println!("hint: rerun with --set {}=<value>", input.name.value);
    }
    NEED_INPUT
}

/// The agent must do `instruction`, then answer `name` of `function`, under the key `function.name`.
fn request(function: &str, f: &Function, instruction: &str, name: &str, json: bool) -> u8 {
    let key = format!("{function}.{name}");
    let (Some(input), Some(spec)) = (f.response(name), response_spec(f, &key, name)) else {
        return fail(json, &format!("unknown answer `{name}`"));
    };
    if json {
        print_json(json!({"kind": "request", "instruction": instruction, "key": key, "answer": spec.answer, "response": input_json(input)}));
    } else {
        println!("request: {instruction}");
        println!("then answer: {key}: {} - {}", shown_type(&spec.r#type, &spec.options), spec.description);
        println!("{}", spec.answer);
        for line in field_lines(spec.fields.as_deref().unwrap_or_default()) {
            println!("{line}");
        }
        println!("scope: standalone; an await of `{function}` gives its key the caller's call scope");
    }
    REQUEST
}

fn fail(json: bool, message: &str) -> u8 {
    if json {
        print_json(json!({"kind": "error", "message": message}));
    } else {
        eprintln!("error: {message}");
    }
    FAILED
}

fn print_json(value: Value) {
    println!("{value}");
}

fn inputs_json(f: &Function) -> Vec<Value> {
    f.inputs.iter().map(input_json).collect()
}

fn input_json(input: &Input) -> Value {
    let kind = match &input.ty {
        InputType::Bool => "boolean",
        InputType::Choice(_) => "union",
        InputType::Text => "string",
        InputType::Format(f) => f.json_name(),
        InputType::Struct(_) => "struct",
        InputType::Callback => "callback",
    };
    let mut v = json!({
        "name": input.name.value,
        "type": kind,
        "description": input.description.value,
    });
    if let Some(options) = input.ty.options() {
        v["options"] = json!(options);
    }
    if let Some(default) = &input.default {
        v["default"] = json!(default.value);
    }
    if let Some(schema) = input.ty.json_schema() {
        v["schema"] = schema;
    }
    v
}

/// `name: type - description`, with the type as TypeScript writes it.
fn input_line(input: &Input) -> String {
    format!("{}: {} - {}", input.name.value, input.ty.ts_type(), input.description.value)
}

#[cfg(test)]
#[path = "cli/tests.rs"]
mod tests;
