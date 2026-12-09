//! Saved runs: a run kept in a file between calls, so a caller sends only its new answers. The file holds the
//! program, its root and entry, the inputs, and the answers so far. It never holds a step: each call steps the
//! flow again with `rein_core::step`, so a step is never stale.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rein_core::project::Project;
use rein_core::step::{invalid_request, step, Answers, StepRequest, StepResponse, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::{exit_code, load_flow};
use crate::scopes;

const ENDED: &str = "the run has ended; start a new one";

/// One saved run, as its file holds it.
#[derive(Serialize, Deserialize)]
struct Saved {
    run: String,
    program: String,
    root: PathBuf,
    entry: String,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    #[serde(default)]
    answers: Answers,
    /// Digest of the program source at start. Empty in a file saved before digests existed: no check then.
    #[serde(default)]
    digest: String,
}

/// Starts a run with its inputs. Returns the run id (none when the start fails), the entry, and the first step.
// ponytail: an error step saves nothing, so a failed start has no run id to retry with.
pub fn start(program: &str, inputs: BTreeMap<String, String>) -> (Option<String>, String, StepResponse) {
    start_with_id(program, inputs, Answers::new(), new_id())
}

/// `start` under a given run id, with the answers it starts with. A run file that already exists under that id is
/// kept, not written again, so the same id names the same run on every call.
fn start_with_id(program: &str, inputs: BTreeMap<String, String>, answers: Answers, run: String) -> (Option<String>, String, StepResponse) {
    let (root, entry) = match scopes::locate(program) {
        Ok(found) => found,
        Err(message) => return (None, String::new(), invalid_request(message)),
    };
    let project = match load_flow(Some(root.clone()), None) {
        Ok((project, _)) => project,
        Err(message) => return (None, entry, invalid_request(message)),
    };
    let saved = Saved { run, program: program.to_string(), root, entry: entry.clone(), inputs, answers, digest: digest(&project) };
    let first = evaluate(&project, &saved);
    if matches!(first, StepResponse::Error { .. }) {
        return (None, entry, first);
    }
    if file(&saved.run).is_ok_and(|path| path.exists()) {
        return (Some(saved.run), entry, first);
    }
    match write(&saved) {
        Ok(()) => (Some(saved.run), entry, first),
        Err(message) => (None, entry, invalid_request(message)),
    }
}

/// The step a run waits on, computed now from the saved inputs and answers.
pub fn status(run: &str) -> StepResponse {
    match open(run) {
        Ok((saved, project)) => match changed(&saved, &project) {
            Some(error) => error,
            None => evaluate(&project, &saved),
        },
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
    if let Some(error) = changed(&saved, &project) {
        return error;
    }
    if evaluate(&project, &saved).asked().is_none() {
        return invalid_request(ENDED);
    }
    if let Some(key) = given.keys().find(|key| saved.answers.contains_key(*key)) {
        return invalid_request(format!("answer `{key}` given twice"));
    }
    saved.answers.extend(given);
    let next = evaluate(&project, &saved);
    if matches!(next, StepResponse::Error { .. }) {
        return next;
    }
    match write(&saved) {
        Ok(()) => next,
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

/// Deletes a run and its file.
pub fn stop(run: &str) -> Result<(), String> {
    fs::remove_file(file(run)?).map_err(|_| unknown(run))
}

/// Every saved run, with the step it waits on and its program. A file that does not open is skipped.
pub fn list() -> Vec<Value> {
    let Ok(folder) = dir() else { return Vec::new() };
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let mut runs: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".json").map(str::to_string))
        .collect();
    runs.sort();
    runs.iter()
        .filter_map(|run| {
            let (saved, project) = open(run).ok()?;
            let mut v = value(Some(run), &evaluate(&project, &saved), false);
            v["program"] = saved.program.into();
            Some(v)
        })
        .collect()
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
pub fn start_cli(program: &str, inputs: &[String], verbose: bool) -> u8 {
    match pairs(inputs, "--input", "name=value") {
        Err(message) => print(None, &invalid_request(message), verbose),
        Ok(inputs) => {
            let (run, _, first) = start(program, inputs);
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

fn print(run: Option<&str>, step: &StepResponse, verbose: bool) -> u8 {
    println!("{}", value(run, step, verbose));
    exit_code(step)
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

fn evaluate(project: &Project, saved: &Saved) -> StepResponse {
    let request = StepRequest {
        version: PROTOCOL_VERSION,
        entry: saved.entry.clone(),
        answers: saved.answers.clone(),
        flow: None,
        inputs: saved.inputs.clone(),
        walk: false,
    };
    step(project, &request)
}

/// The saved run and its project, loaded from the root it was started in.
fn open(run: &str) -> Result<(Saved, Project), String> {
    let saved = read(run)?;
    let (project, _) = load_flow(Some(saved.root.clone()), None)?;
    Ok((saved, project))
}

fn read(run: &str) -> Result<Saved, String> {
    let text = fs::read_to_string(file(run)?).map_err(|_| unknown(run))?;
    serde_json::from_str(&text).map_err(|e| format!("cannot read run `{run}`: {e}"))
}

fn write(saved: &Saved) -> Result<(), String> {
    let folder = dir()?;
    make_folder(&folder)?;
    // A name of its own per write, so concurrent writers never share a temp file.
    let tmp = folder.join(format!("{}.{}-{}.tmp", saved.run, process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let text = serde_json::to_string(saved).map_err(|e| e.to_string())?;
    let result = open_private(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).map_err(|e| format!("cannot write {}: {e}", tmp.display())))
        .and_then(|()| fs::rename(&tmp, file(&saved.run)?).map_err(|e| format!("cannot save run `{}`: {e}", saved.run)));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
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

/// A digest of the program source, to see an edit after the run started.
// shortcut: hashes this project's files only, not linked programs.
fn digest(project: &Project) -> String {
    let mut bytes = Vec::new();
    for (name, file) in &project.files {
        for part in [name, &file.text] {
            bytes.extend_from_slice(&(part.len() as u64).to_le_bytes());
            bytes.extend_from_slice(part.as_bytes());
        }
    }
    format!("{:016x}", fnv1a(&bytes))
}

/// 64-bit FNV-1a. Fixed by specification, so a saved digest stays valid across Rust versions (unlike `DefaultHasher`).
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3))
}

/// An error step when the program source differs from the one the run started with. It starts a new run with the
/// same inputs and the answers the new program still takes, and names it. The id is derived from the old one and the
/// new digest, so every status call names the same restarted run, and a later change starts a new one.
fn changed(saved: &Saved, project: &Project) -> Option<StepResponse> {
    (!saved.digest.is_empty() && saved.digest != digest(project)).then(|| {
        let kept = kept_answers(project, saved);
        let id = format!("{:016x}", fnv1a(format!("{}\n{}", saved.run, digest(project)).as_bytes()));
        let (restarted, _, _) = start_with_id(&saved.program, saved.inputs.clone(), kept, id);
        invalid_request(match restarted {
            Some(new) => format!(
                "the program changed since run `{}` started; it restarted as run `{new}` with the same inputs and the answers it still takes; start from run `{new}`",
                saved.run
            ),
            None => format!("the program changed since run `{}` started; stop it and start a new run", saved.run),
        })
    })
}

/// The answers of a run that the new program still takes. The step names each answer it rejects, and that answer
/// is dropped until the rest hold. An error without a key drops them all.
// shortcut: an error without a key drops every answer, even one the new program accepts, when retrying without the
// unnamed ones would keep it. Upgrade when such an error shows up in a real update.
fn kept_answers(project: &Project, saved: &Saved) -> Answers {
    let mut kept = saved.answers.clone();
    loop {
        let request = StepRequest {
            version: PROTOCOL_VERSION,
            entry: saved.entry.clone(),
            answers: kept.clone(),
            flow: None,
            inputs: saved.inputs.clone(),
            walk: false,
        };
        match step(project, &request) {
            StepResponse::Error { key: Some(key), .. } if kept.remove(&key).is_some() => {}
            StepResponse::Error { .. } => return Answers::new(),
            _ => return kept,
        }
    }
}

/// Opens a file for writing only by the user. The answers may hold private values.
fn open_private(path: &Path) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn make_folder(folder: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))
}

/// The file of a run id. Only letters, digits and `-` are allowed, so an id cannot leave the folder.
fn file(run: &str) -> Result<PathBuf, String> {
    let valid = !run.is_empty() && run.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !valid {
        return Err(format!("invalid run id `{run}`"));
    }
    Ok(dir()?.join(format!("{run}.json")))
}

fn unknown(run: &str) -> String {
    format!("unknown run `{run}`; rein_list or `rein runs` shows the saved runs")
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

#[cfg(test)]
#[path = "saved_run_tests.rs"]
mod tests;
