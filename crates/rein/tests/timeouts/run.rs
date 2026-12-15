//! Budgets of a saved run: a run past its `@timeout` or a request's `timeout` ends with exit code 124, and every later
//! call gives the same timeout. Real short budgets, with a sleep past them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::Duration;

use serde_json::Value;

/// A program folder with `main.rein`, which the test removes at its end. Returns the path of the file.
fn program(tag: &str, main: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rein-timeouts-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.rein");
    fs::write(&file, main).unwrap();
    file
}

/// Runs `rein` with saved runs in `saved`. Returns the exit code and the JSON step it prints.
fn rein(saved: &Path, args: &[&str]) -> (i32, Value) {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").canonicalize().unwrap();
    let out: Output = Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .env("REIN_SAVED_RUNS_DIR", saved)
        .env("REIN_HOME", examples.join("no-user-programs"))
        .env("REIN_SYSTEM_DIRS", "")
        .current_dir(&examples)
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let value = serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"));
    (out.status.code().unwrap_or(-1), value)
}

fn saved_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rein-timeouts-saved-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

/// `main` with a 1s budget, which waits on a request with no budget of its own.
const ONE_SECOND: &str = "/** Ask. */\n@timeout(\"1s\")\nexport default async function main() {\n  /** Ready? */\n  const ready: boolean = await request(`Wait for CI`);\n  if (ready) {\n    return `ok`;\n  }\n  return `no`;\n}\n";

/// `main` with no limit, which waits on a request with a 1s budget.
const REQUEST_ONE_SECOND: &str = "/** Ask. */\n@timeout(0)\nexport default async function main() {\n  /** Ready? */\n  const ready: boolean = await request(`Wait for CI`, { timeout: \"1s\" });\n  if (ready) {\n    return `ok`;\n  }\n  return `no`;\n}\n";

/// `main` with no limit at all.
const NO_LIMIT: &str = "/** Ask. */\n@timeout(0)\nexport default async function main() {\n  /** Ready? */\n  const ready: boolean = await request(`Wait for CI`);\n  if (ready) {\n    return `ok`;\n  }\n  return `no`;\n}\n";

fn start(saved: &Path, file: &Path) -> (String, Value) {
    let (code, first) = rein(saved, &["start", file.to_str().unwrap()]);
    assert_eq!(code, 3, "{first}");
    (first["run"].as_str().unwrap().to_string(), first)
}

#[test]
fn a_run_past_its_budget_ends_with_exit_124_and_every_later_call_repeats_it() {
    let file = program("run", ONE_SECOND);
    let saved = saved_dir("run");
    let (run, first) = start(&saved, &file);
    assert_eq!(first["clock"]["limit_s"], 1, "{first}");

    sleep(Duration::from_millis(1_200));
    let (code, timed) = rein(&saved, &["status", &run]);
    assert_eq!(code, 124, "{timed}");
    assert_eq!(timed["kind"], "timeout", "{timed}");
    assert_eq!(timed["budget"], "run", "{timed}");
    assert_eq!(timed["key"], "main.ready", "{timed}");
    assert_eq!((timed["limit_s"].as_u64(), timed["elapsed_s"].as_u64()), (Some(1), Some(1)), "{timed}");
    assert!(timed["message"].as_str().unwrap().contains("passed its 1s limit"), "{timed}");

    // The reason is kept: a later status and a later answer give the same timeout, not "the run has ended".
    let (code, again) = rein(&saved, &["status", &run]);
    assert_eq!(code, 124, "{again}");
    assert_eq!(again["kind"], "timeout", "{again}");
    let (code, answered) = rein(&saved, &["answer", &run, "main.ready=true"]);
    assert_eq!(code, 124, "{answered}");
    assert_eq!(answered["kind"], "timeout", "{answered}");
    fs::remove_dir_all(saved).unwrap();
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn an_answer_after_the_budget_is_not_taken() {
    let file = program("late", ONE_SECOND);
    let saved = saved_dir("late");
    let (run, _) = start(&saved, &file);
    sleep(Duration::from_millis(1_200));
    let (code, late) = rein(&saved, &["answer", &run, "main.ready=true"]);
    assert_eq!(code, 124, "{late}");
    assert_eq!(late["kind"], "timeout", "{late}");
    fs::remove_dir_all(saved).unwrap();
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn a_request_budget_passes_from_the_moment_the_request_is_returned() {
    let file = program("request", REQUEST_ONE_SECOND);
    let saved = saved_dir("request");
    let (run, _) = start(&saved, &file);
    sleep(Duration::from_millis(1_200));
    let (code, timed) = rein(&saved, &["status", &run]);
    assert_eq!(code, 124, "{timed}");
    assert_eq!(timed["budget"], "request main.ready", "{timed}");
    fs::remove_dir_all(saved).unwrap();
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn a_run_with_no_limit_keeps_waiting() {
    let file = program("nolimit", NO_LIMIT);
    let saved = saved_dir("nolimit");
    let (run, first) = start(&saved, &file);
    assert!(first.get("clock").is_none(), "{first}");
    sleep(Duration::from_millis(1_200));
    let (code, still) = rein(&saved, &["status", &run]);
    assert_eq!(code, 3, "{still}");
    fs::remove_dir_all(saved).unwrap();
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn a_run_saved_without_a_start_never_times_out() {
    let file = program("old", ONE_SECOND);
    let saved = saved_dir("old");
    let (run, _) = start(&saved, &file);
    // A run from before clocks has no `clock` in its file.
    let path = saved.join(format!("{run}.json"));
    let mut text: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    text.as_object_mut().unwrap().remove("clock");
    fs::write(&path, text.to_string()).unwrap();

    sleep(Duration::from_millis(1_200));
    let (code, still) = rein(&saved, &["status", &run]);
    assert_eq!(code, 3, "{still}");
    fs::remove_dir_all(saved).unwrap();
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}
