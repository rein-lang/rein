//! Saved runs: a run kept in a file between calls, so a caller sends only its new answers. The file holds the
//! program, its root and entry, the inputs, and the answers so far. It never holds a step: each call steps the
//! flow again with `rein_core::step`, so a step is never stale. The root is a private copy of the program that
//! the run took at start, so an install of the program mid-run does not change the run.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rein_core::clock::{self, Clock};
use rein_core::flows::{Flow, Scope, MANIFEST, PACKAGE};
use rein_core::schema_types::SCHEMA_FILE_EXT;
use rein_core::project::Project;
use rein_core::step::{invalid_request, step, Answers, StepRequest, StepResponse, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::{exit_code, load_flow};
use crate::run_log::Log;
use crate::saved_run_error::SavedRunError;
use crate::scopes;

const ENDED: &str = "the run has ended; start a new one";

/// One saved run, as its file holds it.
#[derive(Serialize, Deserialize)]
struct Saved {
    run: String,
    program: String,
    /// The run's copy of the program folder, made at start. A file saved before copies existed names the install.
    root: PathBuf,
    entry: String,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    #[serde(default)]
    answers: Answers,
    /// The linked programs the run takes from its copies, by name. A name missing here loads from the install.
    #[serde(default)]
    linked: BTreeMap<String, Pinned>,
    /// The run's clock. A run saved before clocks existed has none, so it has no limit and never times out.
    #[serde(default)]
    clock: Clock,
    /// The timeout step, once a budget passed. The run has ended, so every later call gives this step again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timed_out: Option<StepResponse>,
}

/// A linked program's copy in the run's folder, and the entry a hand-off to it starts at.
#[derive(Clone, Serialize, Deserialize)]
struct Pinned {
    root: PathBuf,
    entry: String,
}

/// Starts a run with its inputs and its run budget. `timeout` is the budget text of `--timeout`, or `None` for the
/// `@timeout` of `main`. Returns the run id (none when the start fails), the entry, and the first step.
// ponytail: an error step saves nothing, so a failed start has no run id to retry with.
pub fn start(program: &str, inputs: BTreeMap<String, String>, timeout: Option<&str>) -> (Option<String>, String, StepResponse) {
    let (root, entry) = match scopes::locate(program) {
        Ok(found) => found,
        Err(message) => return (None, String::new(), invalid_request(message)),
    };
    let (project, _) = match load_flow(Some(root.clone()), None) {
        Ok(loaded) => loaded,
        Err(message) => return (None, entry, invalid_request(message)),
    };
    let env = env::var("REIN_TIMEOUT").ok();
    let limit = match clock::run_limit(&project, &entry, timeout, env.as_deref()) {
        Ok(limit) => limit,
        Err(message) => return (None, entry, invalid_request(message)),
    };
    let run = new_id();
    let now = now_ms();
    let mut saved = Saved {
        run,
        program: program.to_string(),
        root,
        entry: entry.clone(),
        inputs,
        answers: Answers::new(),
        linked: BTreeMap::new(),
        clock: Clock::start(now, limit),
        timed_out: None,
    };
    let first = evaluate(&project, &mut saved, now);
    if matches!(first, StepResponse::Error { .. }) {
        return (None, entry, first);
    }
    match snapshot(&project, &saved.run) {
        Ok((root, linked)) => {
            saved.root = root;
            saved.linked = linked;
        }
        Err(message) => {
            discard(&saved.run);
            return (None, entry, invalid_request(message));
        }
    }
    match write(&saved) {
        Ok(()) => (Some(saved.run), entry, first),
        Err(message) => {
            discard(&saved.run);
            (None, entry, invalid_request(message))
        }
    }
}

/// Removes the copy of a run that did not start. Its run file was never written.
fn discard(run: &str) {
    if let Ok(folder) = program_dir(run) {
        let _ = fs::remove_dir_all(folder);
    }
}

/// Copies the program and each linked program into the run's folder. Returns the copy of the program and the copies of
/// the linked programs. Each copy holds its `.rein` and `.schema.json` files, plus `rein.json` and `package.json`.
/// A linked program is copied under `programs/<name>`, so a reinstall of it mid-run does not change the run.
fn snapshot(project: &Project, run: &str) -> Result<(PathBuf, BTreeMap<String, Pinned>), String> {
    let folder = program_dir(run)?;
    copy_program(&project.root, &folder)?;
    let mut linked = BTreeMap::new();
    for (name, loaded) in &project.programs {
        let Ok(program) = loaded else { continue };
        let root = folder.join("programs").join(copy_name(name)?);
        copy_program(&program.flow.root, &root)?;
        linked.insert(name.clone(), Pinned { root, entry: program.entry.clone() });
    }
    Ok((folder, linked))
}

/// The folder name of a linked program's copy. A name with a path part is refused, so a copy stays in its folder.
fn copy_name(name: &str) -> Result<&str, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err(format!("cannot copy program `{name}`: its name is not a folder name"));
    }
    Ok(name)
}

/// Copies the files of the program at `root` into `folder`. The copy keeps the paths the files have under `root`.
fn copy_program(root: &Path, folder: &Path) -> Result<(), String> {
    let mut files = Vec::new();
    program_files(root, &mut BTreeSet::new(), &mut files);
    files.extend([MANIFEST, PACKAGE].map(|name| root.join(name)).into_iter().filter(|p| p.is_file()));
    make_folder(folder)?;
    for path in files {
        let rel = path.strip_prefix(root).map_err(|e| format!("cannot copy {}: {e}", path.display()))?;
        let target = folder.join(rel);
        if let Some(parent) = target.parent() {
            make_folder(parent)?;
        }
        fs::copy(&path, &target).map_err(|e| format!("cannot copy {}: {e}", path.display()))?;
    }
    Ok(())
}

/// The files under `dir` that the loader can read: every `.rein` and `.schema.json` file, in any folder. A schema is
/// read by its import path, so a folder that the loader skips for `.rein` files (a nested flow, `target`,
/// `node_modules`) still gets its schemas copied. Only `.git` is left out. Follows symlinks, visits each folder once.
fn program_files(dir: &Path, seen: &mut BTreeSet<PathBuf>, out: &mut Vec<PathBuf>) {
    let Ok(canonical) = fs::canonicalize(dir) else { return };
    if !seen.insert(canonical) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = fs::metadata(&path) else { continue };
        if meta.is_dir() {
            if name != ".git" {
                program_files(&path, seen, out);
            }
        } else if meta.is_file() && (name.ends_with(".rein") || name.ends_with(SCHEMA_FILE_EXT)) {
            out.push(path);
        }
    }
}

/// The step a run waits on, computed now from the saved inputs and answers. A call may start a budget, or end the run
/// with a timeout; either is saved.
pub fn status(run: &str) -> StepResponse {
    // The lock keeps a status from saving over an answer that another call writes at the same time.
    let _lock = match Lock::take(run) {
        Ok(lock) => lock,
        Err(message) => return invalid_request(message),
    };
    match open(run) {
        Ok((mut saved, project)) => {
            let before = saved_text(&saved);
            let newly = saved.timed_out.is_none();
            let next = evaluate(&project, &mut saved, now_ms());
            settle(&before, &saved, next, newly)
        }
        Err(message) => invalid_request(message),
    }
}

/// Adds answers to a run and steps it. An answer that fails leaves the file as it was, and returns the error.
pub fn answer(run: &str, given: BTreeMap<String, String>) -> StepResponse {
    // The lock covers read, add and write, so two answers cannot lose one.
    let _lock = match Lock::take(run) {
        Ok(lock) => lock,
        Err(message) => return invalid_request(message),
    };
    let (mut saved, project) = match open(run) {
        Ok(found) => found,
        Err(message) => return invalid_request(message),
    };
    let before = saved_text(&saved);
    let now = now_ms();
    // A budget that passed before this answer ends the run: the answer is not taken.
    let newly = saved.timed_out.is_none();
    let current = evaluate(&project, &mut saved, now);
    if current.is_timeout() {
        return settle(&before, &saved, current, newly);
    }
    if current.asked().is_none() {
        return invalid_request(ENDED);
    }
    if let Some(key) = given.keys().find(|key| saved.answers.contains_key(*key)) {
        return invalid_request(format!("answer `{key}` given twice"));
    }
    saved.answers.extend(given);
    let next = evaluate(&project, &mut saved, now);
    if matches!(next, StepResponse::Error { .. }) && !next.is_timeout() {
        return next;
    }
    settle(&before, &saved, next, newly)
}

/// The run's file text as it is now. Two texts that differ mean a call changed the run.
fn saved_text(saved: &Saved) -> String {
    serde_json::to_string(saved).unwrap_or_default()
}

/// Ends a call on a run: saves the run when the call changed it, and logs a timeout that this call found first.
/// Returns `step`, or the error of the save.
fn settle(before: &str, saved: &Saved, step: StepResponse, newly: bool) -> StepResponse {
    if newly && step.is_timeout() {
        Log::process("run").timeout(&saved.run, &step);
    }
    if saved_text(saved) == before {
        return step;
    }
    match write(saved) {
        Ok(()) => step,
        Err(message) => invalid_request(message),
    }
}

/// Answers the key the run waits on. Returns that key, and the next step. The key is empty when the run has no
/// key to answer.
pub fn answer_asked(run: &str, value: String) -> (String, StepResponse) {
    let current = status(run);
    match current.asked() {
        Some(key) => {
            let key = key.to_string();
            let next = answer(run, BTreeMap::from([(key.clone(), value)]));
            (key, next)
        }
        None if matches!(current, StepResponse::Error { .. }) => (String::new(), current),
        None => (String::new(), invalid_request(ENDED)),
    }
}

/// Deletes a run, its file and its copy of the program.
pub fn stop(run: &str) -> Result<(), String> {
    let path = file(run)?;
    fs::remove_file(path)
        .map_err(|e| SavedRunError::from_run_file(run, e, |name, cause| SavedRunError::Unremovable { run: name, cause }))?;
    match fs::remove_dir_all(program_dir(run)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("cannot remove the copy of run `{run}`: {e}")),
        _ => Ok(()),
    }
}

/// How many saved runs `list` shows when a caller does not ask for more.
pub const DEFAULT_LIMIT: usize = 20;

/// The newest saved runs, newest started first, with the step each waits on and its program. Only the runs within
/// `limit` are opened. A run within `limit` that does not open is an error entry in its place. The second value is
/// a notice when runs were left out, else `None`.
pub fn list(limit: usize) -> Result<(Vec<Value>, Option<String>), SavedRunError> {
    let folder = dir().map_err(SavedRunError::NoStore)?;
    let store = |e: io::Error| SavedRunError::Store { folder: folder.display().to_string(), cause: e.to_string() };
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((Vec::new(), None)),
        Err(e) => return Err(store(e)),
    };
    let names = entries.map(|entry| entry.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>().map_err(store)?;
    let runs: Vec<String> = names
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .filter_map(|name| name.strip_suffix(".json").map(str::to_string))
        .collect();
    let total = runs.len();
    let shown = newest(runs, limit);
    let left = total - shown.len();
    let next = limit.max(DEFAULT_LIMIT / 2).saturating_mul(2).min(total);
    let notice = (left > 0).then(|| match left {
        1 => format!("1 older saved run is not shown; a higher limit shows more, such as {next} (rein runs --limit {next}, or the limit argument of rein_list). A high limit can be slow."),
        _ => format!("{left} older saved runs are not shown; a higher limit shows more, such as {next} (rein runs --limit {next}, or the limit argument of rein_list). A high limit can be slow."),
    });
    let listed = shown
        .iter()
        .filter_map(|run| {
            let opened = match read(run) {
                Ok(saved) => load_run(&saved).map(|project| (saved, project)),
                // The run was stopped after the listing began, so it is left out.
                Err(SavedRunError::Unknown(_)) => return None,
                Err(e) => Err(e.to_string()),
            };
            Some(match opened {
                Ok((mut saved, project)) => {
                    let next = evaluate(&project, &mut saved, now_ms());
                    let mut v = value(Some(run), &next, false);
                    v["program"] = saved.program.clone().into();
                    v["clock"] = deadline_json(&saved, now_ms());
                    v
                }
                Err(message) => value(Some(run), &invalid_request(message), false),
            })
        })
        .collect();
    Ok((listed, notice))
}

/// Reads a `--limit` value: a whole number, 0 or more.
pub fn parse_limit(text: &str) -> Result<usize, SavedRunError> {
    text.parse().map_err(|e: std::num::ParseIntError| match e.kind() {
        std::num::IntErrorKind::PosOverflow => SavedRunError::LimitTooBig,
        _ => SavedRunError::LimitNotWhole,
    })
}

/// The step as JSON, with the run id added as `run`. Without `verbose`, the saved `answers` and the `trace` are left out.
pub fn value(run: Option<&str>, step: &StepResponse, verbose: bool) -> Value {
    let mut v = serde_json::to_value(step).unwrap_or_default();
    if let Some(map) = v.as_object_mut() {
        if let Some(id) = run {
            map.insert("run".into(), id.into());
        }
        if !verbose {
            map.remove("answers");
            map.remove("trace");
        }
    }
    v
}

/// `rein start PROGRAM --input name=value ...`: prints the run id and the first step as JSON. An input is a string,
/// format or schema value, or a member of a string-literal union.
pub fn start_cli(program: &str, inputs: &[String], timeout: Option<&str>, verbose: bool) -> u8 {
    match pairs(inputs, "--input", "name=value") {
        Err(message) => print(None, &invalid_request(message), verbose),
        Ok(inputs) => {
            let (run, _, first) = start(program, inputs, timeout);
            print(run.as_deref(), &first, verbose)
        }
    }
}

/// `rein status RUN`: prints the step the run waits on as JSON.
pub fn status_cli(run: &str, verbose: bool) -> u8 {
    print(Some(run), &status(run), verbose)
}

/// `rein answer RUN key=value ...`: prints the next step as JSON.
pub fn answer_cli(run: &str, answers: &[String], verbose: bool) -> u8 {
    match pairs(answers, "answer", "key=value") {
        Err(message) => {
            // `rein answer` takes positional key=value only: no --answer or --stdin flag.
            let message = if crate::cli::has_split_json(answers) {
                format!("{message}; quote the whole key=value for a JSON answer, such as 'main.pick={{\"pr\":\"x\"}}'")
            } else {
                message
            };
            print(Some(run), &invalid_request(message), verbose)
        }
        Ok(given) => print(Some(run), &answer(run, given), verbose),
    }
}

/// `rein stop RUN`: deletes the run.
pub fn stop_cli(run: &str) -> u8 {
    match stop(run) {
        Ok(()) => {
            println!("{}", json!({"run": run, "stopped": true}));
            0
        }
        Err(message) => print(Some(run), &invalid_request(message), false),
    }
}

/// Prints a step of a run, with the run's clock, and returns its exit code. A step with no saved run has an empty clock.
fn print(run: Option<&str>, step: &StepResponse, verbose: bool) -> u8 {
    let mut v = value(run, step, verbose);
    v["clock"] = run.and_then(|r| read(r).ok()).map_or_else(|| json!({}), |saved| deadline_json(&saved, now_ms()));
    println!("{v}");
    exit_code(step)
}

/// The run's deadline as JSON: its limit, the time spent and the time left, in whole seconds. `{}` when the run has
/// no limit or no start, such as a run saved before clocks existed.
fn deadline_json(saved: &Saved, now: u64) -> Value {
    let (Some(started), Some(limit)) = (saved.clock.started_at, saved.clock.limit_ms) else {
        return json!({});
    };
    let elapsed = now.saturating_sub(started);
    json!({
        "limit_s": limit / 1000,
        "elapsed_s": elapsed / 1000,
        "remaining_s": limit.saturating_sub(elapsed) / 1000,
    })
}

/// The wall-clock time in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// `name=value` items, one per flag. A name that repeats is an error.
fn pairs(items: &[String], flag: &str, shape: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for item in items {
        let (name, value) = item.split_once('=').ok_or_else(|| format!("invalid {flag} `{item}`; expected {shape}"))?;
        if map.insert(name.to_string(), value.to_string()).is_some() {
            return Err(format!("`{name}` given twice"));
        }
    }
    Ok(map)
}

/// The step a run waits on at `now`. A budget that passed ends the run: the timeout step is kept, and every later call
/// gives that step again. Starts each budget that begins now, in the clock of `saved`.
fn evaluate(project: &Project, saved: &mut Saved, now: u64) -> StepResponse {
    if let Some(timed_out) = &saved.timed_out {
        return timed_out.clone();
    }
    let request = StepRequest {
        version: PROTOCOL_VERSION,
        entry: saved.entry.clone(),
        answers: saved.answers.clone(),
        flow: None,
        inputs: saved.inputs.clone(),
        walk: false,
    };
    let next = step(project, &request);
    let label = format!("run {}", saved.run);
    match clock::enforce(project, &saved.entry, &saved.answers, &next, &mut saved.clock, &label, now) {
        Some(timeout) => {
            saved.timed_out = Some(timeout.clone());
            timeout
        }
        None => next,
    }
}

/// The saved run and its project, loaded from the copies the run made at start.
fn open(run: &str) -> Result<(Saved, Project), String> {
    let saved = read(run)?;
    let project = load_run(&saved)?;
    Ok((saved, project))
}

/// The project of a run: its copy, with each linked program from its copy. Only the root and entry of a copy are read.
fn load_run(saved: &Saved) -> Result<Project, String> {
    let mut project = Project::load(&saved.root).map_err(|e| format!("cannot read {}: {e}", saved.root.display()))?;
    // A run saved before budgets has an entry with no `@timeout`. Its copy keeps no limit, as the README says, so
    // the missing-`@timeout` error does not stop it. `shortcut: copies saved before budgets only, drop when none are left`.
    let entry = project.entry().to_string();
    if let Some(sf) = project.files.get_mut(&entry) {
        if sf.function.timeout.is_none() {
            let span = sf.function.header;
            sf.function.timeout = Some(rein_core::ast::Spanned { value: "0".to_string(), span });
        }
    }
    let linked = saved.linked.clone();
    project.link_programs(&move |name: &str| match linked.get(name) {
        Some(pinned) => Ok(Flow {
            name: name.to_string(),
            scope: Scope::User,
            root: pinned.root.clone(),
            description: String::new(),
            entry: pinned.entry.clone(),
            shadowed_by: None,
            version: None,
            engines_rein: None,
        }),
        None => scopes::find(name),
    });
    Ok(project)
}

fn read(run: &str) -> Result<Saved, SavedRunError> {
    let text = fs::read_to_string(file(run)?)
        .map_err(|e| SavedRunError::from_run_file(run, e, |name, cause| SavedRunError::Unreadable { run: name, cause }))?;
    serde_json::from_str(&text).map_err(|e| SavedRunError::Corrupt { run: run.to_string(), cause: e.to_string() })
}

fn write(saved: &Saved) -> Result<(), String> {
    let folder = dir()?;
    make_folder(&folder)?;
    let text = serde_json::to_string(saved).map_err(|e| e.to_string())?;
    let target = file(&saved.run)?;
    retry_once_if_full(|| save_once(&folder, &saved.run, &text, &target)).map_err(|e| {
        if e.kind() == ErrorKind::StorageFull {
            format!("cannot save run `{}`: the disk is full. The last saved state is kept; send the answer again.", saved.run)
        } else {
            format!("cannot save run `{}`: {e}", saved.run)
        }
    })
}

/// Writes the run to a temp file, then renames it over the run file. A failed write leaves the last saved state.
fn save_once(folder: &Path, run: &str, text: &str, target: &Path) -> io::Result<()> {
    // A name of its own per write, so concurrent writers never share a temp file.
    let tmp = folder.join(format!("{}.{}-{}.tmp", run, process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    // sync_all makes a late ENOSPC fail here, before the rename can replace the last state.
    let result = open_private(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&tmp, target));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// A full disk can free up in a moment, so a full-disk failure gets one retry.
fn retry_once_if_full<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    match attempt() {
        Err(e) if e.kind() == ErrorKind::StorageFull => attempt(),
        other => other,
    }
}

/// An exclusive lock on one run, a file made with `create_new` and removed on drop.
struct Lock(PathBuf);

impl Lock {
    fn take(run: &str) -> Result<Lock, String> {
        let folder = dir()?;
        make_folder(&folder)?;
        let path = file(run)?.with_extension("lock");
        for _ in 0..500 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Lock(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // shortcut: a lock older than 30 s is taken as left by a crash; a slow holder could lose it.
                    let age = fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                    if age.is_some_and(|age| age > Duration::from_secs(30)) {
                        let _ = fs::remove_file(&path);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(format!("cannot lock run `{run}`: {e}")),
            }
        }
        Err(format!("run `{run}` is locked by another call; try again"))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Opens a file for writing only by the user. The answers may hold private values.
fn open_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn make_folder(folder: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))
}

/// The file of a run id. Only letters, digits and `-` are allowed, so an id cannot leave the folder.
fn file(run: &str) -> Result<PathBuf, SavedRunError> {
    Ok(dir().map_err(SavedRunError::NoStore)?.join(format!("{}.json", checked_id(run)?)))
}

/// The folder of a run's copy of the program. It is named without `.json`, so `list` skips it.
fn program_dir(run: &str) -> Result<PathBuf, String> {
    Ok(dir()?.join(format!("{}.program", checked_id(run)?)))
}

fn checked_id(run: &str) -> Result<&str, SavedRunError> {
    let valid = !run.is_empty() && run.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !valid {
        return Err(SavedRunError::InvalidId(run.to_string()));
    }
    Ok(run)
}

/// `REIN_SAVED_RUNS_DIR`, else `$XDG_STATE_HOME/rein/saved-runs`, else `~/.local/state/rein/saved-runs`.
fn dir() -> Result<PathBuf, String> {
    dir_from(env::var_os("REIN_SAVED_RUNS_DIR"), env::var_os("XDG_STATE_HOME"), env::var_os("HOME"))
}

fn dir_from(saved: Option<OsString>, state: Option<OsString>, home: Option<OsString>) -> Result<PathBuf, String> {
    if let Some(saved) = saved.filter(|s| !s.is_empty()) {
        return Ok(saved.into());
    }
    if let Some(state) = state.filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(state).join("rein").join("saved-runs"));
    }
    home.filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".local/state/rein/saved-runs"))
        .ok_or_else(|| "no home folder: set REIN_SAVED_RUNS_DIR".to_string())
}

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// A run id unique across processes: time, process id, and a counter for this process.
fn new_id() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    format!("run-{ms:x}-{}-{}", process::id(), COUNT.fetch_add(1, Ordering::Relaxed))
}

/// The time (hex ms), process id and counter of a run id, as numbers. None for any other name.
fn parts(run: &str) -> Option<(u128, u32, usize)> {
    let mut it = run.strip_prefix("run-")?.split('-');
    let (ms, pid, count) = (it.next()?, it.next()?, it.next()?);
    let decimal = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if it.next().is_some() || !ms.bytes().all(|b| b.is_ascii_hexdigit()) || !decimal(pid) || !decimal(count) {
        return None;
    }
    Some((u128::from_str_radix(ms, 16).ok()?, pid.parse().ok()?, count.parse().ok()?))
}

/// The names newest first, compared by their parts as numbers, then by name. A name of another shape is the oldest.
/// Keeps `limit` names.
fn newest(mut runs: Vec<String>, limit: usize) -> Vec<String> {
    runs.sort_by(|a, b| parts(b).cmp(&parts(a)).then_with(|| b.cmp(a)));
    runs.truncate(limit);
    runs
}

#[cfg(test)]
#[path = "saved_run_tests.rs"]
mod tests;
