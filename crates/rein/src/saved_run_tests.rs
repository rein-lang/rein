use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::{dir_from, file, fnv1a, read, start, status, value, write};
use rein_core::step::StepResponse;

fn os(s: &str) -> Option<OsString> {
    Some(OsString::from(s))
}

#[test]
fn the_folder_is_the_override_then_xdg_state_then_home() {
    assert_eq!(dir_from(os("/x"), os("/s"), os("/h")).unwrap(), PathBuf::from("/x"));
    assert_eq!(dir_from(None, os("/s"), os("/h")).unwrap(), PathBuf::from("/s/rein/saved-runs"));
    assert_eq!(dir_from(os(""), None, os("/h")).unwrap(), PathBuf::from("/h/.local/state/rein/saved-runs"));
}

#[test]
fn with_no_folder_at_all_the_error_names_the_override() {
    let err = dir_from(None, None, None).unwrap_err();
    assert!(err.contains("REIN_SAVED_RUNS_DIR"), "{err}");
}

#[test]
fn a_run_id_with_a_path_separator_is_refused() {
    assert!(file("../etc").is_err());
    assert!(file("run/x").is_err());
    assert!(file("").is_err());
}

#[test]
fn a_run_id_from_new_id_is_accepted() {
    let id = super::new_id();
    assert!(file(&id).is_ok(), "{id}");
}

#[test]
fn an_error_step_leaves_out_answers_and_trace_by_default() {
    let step = rein_core::step::invalid_request("bad");
    let small = value(Some("r"), &step, false);
    assert_eq!(small["kind"], "error", "{small}");
    assert!(small.get("answers").is_none() && small.get("trace").is_none(), "{small}");
}

#[test]
fn value_leaves_out_answers_and_trace_unless_verbose() {
    let step: StepResponse = serde_json::from_value(serde_json::json!({
        "kind": "done", "version": 1, "instruction": "x", "answers": {"a": "b"}, "trace": ["main"]
    }))
    .unwrap();
    let small = value(Some("r"), &step, false);
    assert!(small.get("answers").is_none() && small.get("trace").is_none(), "{small}");
    assert_eq!(small["run"], "r");
    let full = value(Some("r"), &step, true);
    assert!(full["answers"].is_object() && full["trace"].is_array(), "{full}");
}

#[cfg(unix)]
#[test]
fn the_folder_and_file_are_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("rein-modes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let folder = base.join("saved");
    super::make_folder(&folder).unwrap();
    let path = folder.join("f.json");
    super::open_private(&path).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&folder), mode(&path)), (0o700, 0o600));
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn the_digest_algorithm_is_pinned_to_fnv1a() {
    // Published 64-bit FNV-1a vectors. A change here would break every saved run.
    assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
    assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
    assert_eq!(fnv1a(b"foobar"), 0x85944171f73967e8);
}

/// Both tests set `REIN_SAVED_RUNS_DIR`, a process-wide variable, so they take turns.
static FOLDER: Mutex<()> = Mutex::new(());

/// A run of the example program whose saved digest no longer matches the program.
fn changed_run(folder: &Path) -> (String, BTreeMap<String, String>) {
    let _ = fs::remove_dir_all(folder);
    std::env::set_var("REIN_SAVED_RUNS_DIR", folder);
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/rein/pr-handling/main.rein");
    let inputs = BTreeMap::from([("pr".to_string(), "https://github.com/o/r/pull/1".to_string())]);
    let (old, _, _) = start(program.to_str().unwrap(), inputs.clone());
    let old = old.expect("the program starts");
    let mut stale = read(&old).unwrap();
    stale.digest = "0000000000000000".into();
    write(&stale).unwrap();
    (old, inputs)
}

/// The run ids of the saved files, except `old`.
fn other_runs(folder: &Path, old: &str) -> Vec<String> {
    fs::read_dir(folder)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".json").map(str::to_string))
        .filter(|run| run != old)
        .collect()
}

#[test]
fn a_changed_program_restarts_the_run_with_the_same_inputs() {
    let _guard = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let folder = std::env::temp_dir().join(format!("rein-restart-{}", std::process::id()));
    let (old, inputs) = changed_run(&folder);

    let message = value(Some(&old), &status(&old), false)["message"].as_str().unwrap().to_string();
    let runs = other_runs(&folder, &old);
    assert_eq!(runs.len(), 1, "{runs:?}");
    let new = &runs[0];
    assert!(message.contains(&format!("start from run `{new}`")), "{message}");
    assert_eq!(read(new).unwrap().inputs, inputs);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn status_on_a_changed_run_names_the_same_restart_every_time() {
    let _guard = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let folder = std::env::temp_dir().join(format!("rein-restart-twice-{}", std::process::id()));
    let (old, _) = changed_run(&folder);

    let first = value(Some(&old), &status(&old), false)["message"].as_str().unwrap().to_string();
    let second = value(Some(&old), &status(&old), false)["message"].as_str().unwrap().to_string();
    let restarted = first.split("restarted as run `").nth(1).and_then(|rest| rest.split('`').next()).unwrap().to_string();
    assert_eq!(first, second);
    assert!(first.contains(&format!("start from run `{restarted}`")), "{first}");
    assert_eq!(other_runs(&folder, &old), vec![restarted], "{first}");
    fs::remove_dir_all(&folder).unwrap();
}
