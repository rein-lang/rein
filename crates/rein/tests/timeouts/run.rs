//! Budgets of a saved run: a run past its `@timeout` or a request's `timeout` ends with exit code 124, and every later
//! call gives the same timeout. Real short budgets, with a sleep past them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{json, Value};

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
    assert_eq!(timed["reason"], "timeout", "{timed}");
    assert_eq!(timed["budget"], "run", "{timed}");
    assert_eq!(timed["key"], "main.ready", "{timed}");
    assert_eq!((timed["limit_s"].as_u64(), timed["elapsed_s"].as_u64()), (Some(1), Some(1)), "{timed}");
    assert!(timed["message"].as_str().unwrap().contains("passed its 1s limit"), "{timed}");

    // The reason is kept: a later status and a later answer give the same timeout, not "the run has ended".
    let (code, again) = rein(&saved, &["status", &run]);
    assert_eq!(code, 124, "{again}");
    assert_eq!(again["reason"], "timeout", "{again}");
    let (code, answered) = rein(&saved, &["answer", &run, "main.ready=true"]);
    assert_eq!(code, 124, "{answered}");
    assert_eq!(answered["reason"], "timeout", "{answered}");
    let _ = fs::remove_dir_all(saved);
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
    assert_eq!(late["reason"], "timeout", "{late}");
    let _ = fs::remove_dir_all(saved);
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
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

/// `main` with no limit awaits `wait`, which has a 1s budget, with `?? false`.
const CALLS_WITH_FALLBACK: &str = "import { wait } from \"./wait\";\n/** Start. */\n@timeout(0)\nexport default async function main() {\n  /** Did wait finish? */\n  const a: boolean = await wait ?? false;\n  if (a) {\n    return `done`;\n  }\n  return `skipped`;\n}\n";

/// A callee with a 1s budget that asks one request.
const WAIT_ONE_SECOND: &str = "/** Ask. */\n@timeout(\"1s\")\nexport default async function wait() {\n  /** Ok? */\n  const ok: boolean = await request(`Ask`);\n  if (ok) {\n    return `ok`;\n  }\n  return `no`;\n}\n";

#[test]
fn a_call_in_time_gives_its_answer_and_a_call_past_its_budget_gives_the_fallback() {
    let file = program("fallback", CALLS_WITH_FALLBACK);
    fs::write(file.with_file_name("wait.rein"), WAIT_ONE_SECOND).unwrap();
    let saved = saved_dir("fallback");

    // In time: the callee's own answers decide.
    let (run, first) = start(&saved, &file);
    assert_eq!(first["key"], "main.a>wait.ok", "{first}");
    let (code, result) = rein(&saved, &["answer", &run, "main.a>wait.ok=true"]);
    assert_eq!((code, result["key"].as_str()), (3, Some("main.a")), "{result}");
    let (code, finished) = rein(&saved, &["answer", &run, "main.a=true"]);
    assert_eq!((code, finished["instruction"].as_str()), (0, Some("done")), "{finished}");

    // Past the callee's budget: the fallback answers `main.a`, and the walk goes on, with no timeout.
    let (run, _) = start(&saved, &file);
    sleep(Duration::from_millis(1_200));
    let (code, caught) = rein(&saved, &["status", &run]);
    assert_eq!((code, caught["instruction"].as_str()), (0, Some("skipped")), "{caught}");
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn a_run_with_no_limit_keeps_waiting() {
    let file = program("nolimit", NO_LIMIT);
    let saved = saved_dir("nolimit");
    let (run, first) = start(&saved, &file);
    assert_eq!(first["clock"], json!({}), "{first}");
    sleep(Duration::from_millis(1_200));
    let (code, still) = rein(&saved, &["status", &run]);
    assert_eq!(code, 3, "{still}");
    let _ = fs::remove_dir_all(saved);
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
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

/// `rein` with `args`, `env` set, and `stdin` written to it. Returns the exit code, and the JSON it prints on stdout.
fn rein_with(saved: &Path, env: &[(&str, &str)], args: &[&str], stdin: &str) -> (i32, Value) {
    use std::io::Write;
    use std::process::Stdio;
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").canonicalize().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rein"));
    command
        .env("REIN_RUNS_DIR", "")
        .env("REIN_SAVED_RUNS_DIR", saved)
        .env("REIN_HOME", examples.join("no-user-programs"))
        .env("REIN_SYSTEM_DIRS", "")
        .envs(env.iter().copied())
        .current_dir(&examples)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let value = serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"));
    (out.status.code().unwrap_or(-1), value)
}

#[test]
fn the_flag_sets_the_run_budget_and_zero_removes_it() {
    let file = program("flag", ONE_SECOND);
    let saved = saved_dir("flag");
    // `--timeout 5s` overrides the 1s annotation of `main`.
    let (code, first) = rein(&saved, &["start", file.to_str().unwrap(), "--timeout", "5s"]);
    assert_eq!(code, 3, "{first}");
    assert_eq!(first["clock"]["limit_s"], 5, "{first}");
    // `--timeout 0` means no limit for that run.
    let (code, none) = rein(&saved, &["start", file.to_str().unwrap(), "--timeout", "0"]);
    assert_eq!(code, 3, "{none}");
    assert_eq!(none["clock"], json!({}), "{none}");
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn the_environment_sets_the_budget_and_the_flag_wins_over_it() {
    let file = program("env", NO_LIMIT);
    let saved = saved_dir("env");
    let env = [("REIN_TIMEOUT", "2s")];
    let (_, from_env) = rein_with(&saved, &env, &["start", file.to_str().unwrap()], "");
    assert_eq!(from_env["clock"]["limit_s"], 2, "{from_env}");
    let (_, from_flag) = rein_with(&saved, &env, &["start", file.to_str().unwrap(), "--timeout", "7s"], "");
    assert_eq!(from_flag["clock"]["limit_s"], 7, "{from_flag}");
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn the_environment_overrides_the_annotation_and_a_zero_flag_overrides_the_environment() {
    let file = program("precedence", ONE_SECOND);
    let saved = saved_dir("precedence");
    let env = [("REIN_TIMEOUT", "2s")];
    // `REIN_TIMEOUT` beats the 1s annotation of `main`.
    let (_, from_env) = rein_with(&saved, &env, &["start", file.to_str().unwrap()], "");
    assert_eq!(from_env["clock"]["limit_s"], 2, "{from_env}");
    // `--timeout 0` beats `REIN_TIMEOUT`: that run has no limit.
    let (code, none) = rein_with(&saved, &env, &["start", file.to_str().unwrap(), "--timeout", "0"], "");
    assert_eq!(code, 3, "{none}");
    assert_eq!(none["clock"], json!({}), "{none}");
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn a_budget_that_does_not_read_is_refused_with_the_units() {
    let file = program("bad", ONE_SECOND);
    let saved = saved_dir("bad");
    let (code, bad) = rein(&saved, &["start", file.to_str().unwrap(), "--timeout", "soon"]);
    assert_eq!(code, 1, "{bad}");
    assert!(bad["message"].as_str().unwrap().contains("Units: s, m (or min), h, d, w"), "{bad}");
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn a_stateless_step_sends_its_clock_back_and_times_out() {
    let file = program("stateless", ONE_SECOND);
    let saved = saved_dir("stateless");
    let path = file.to_str().unwrap();
    // The first call starts the clock; the reply carries it.
    let (code, first) = rein_with(&saved, &[], &["step", path, "--timeout", "1s", "--json"], "");
    assert_eq!(code, 0, "{first}");
    let clock = first["clock"].clone();
    assert_eq!(clock["limit_ms"], 1000, "{first}");

    sleep(Duration::from_millis(1_200));
    // The caller sends the clock back with its request. The budget has passed, so the step is a timeout.
    let request = json!({"flow": path, "clock": clock}).to_string();
    let (code, late) = rein_with(&saved, &[], &["step", "--stdin"], &request);
    assert_eq!(code, 124, "{late}");
    assert_eq!(late["reason"], "timeout", "{late}");
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

/// A stateless walk over `ONE_SECOND` with `--answer`. The first call starts the clock with `timeout` and asks. The
/// caller waits `wait`, then answers with the clock sent back by `--clock`. Returns the exit code and step of the answer.
fn walk_with_answer(tag: &str, timeout: &str, wait: Duration) -> (i32, Value) {
    walk_with_answer_on(tag, ONE_SECOND, timeout, wait)
}

/// The same walk as [`walk_with_answer`], over the program `source`.
fn walk_with_answer_on(tag: &str, source: &str, timeout: &str, wait: Duration) -> (i32, Value) {
    let file = program(tag, source);
    let saved = saved_dir(tag);
    let path = file.to_str().unwrap();
    let (code, first) = rein_with(&saved, &[], &["step", path, "--timeout", timeout, "--json"], "");
    assert_eq!(code, 0, "{first}");
    let answer = format!("{}=true", first["key"].as_str().unwrap());
    let clock = first["clock"].to_string();
    sleep(wait);
    let args = ["step", path, "--answer", answer.as_str(), "--clock", clock.as_str(), "--json"];
    let second = rein_with(&saved, &[], &args, "");
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
    second
}

#[test]
fn a_stateless_answer_within_the_budget_is_taken() {
    let (code, second) = walk_with_answer("walk-in", "5s", Duration::ZERO);
    assert_eq!(code, 0, "{second}");
    assert_eq!(second["kind"], "done", "{second}");
}

#[test]
fn a_stateless_answer_after_the_budget_ends_the_run_with_exit_124() {
    let (code, late) = walk_with_answer("walk-late", "1s", Duration::from_millis(1_200));
    assert_eq!(code, 124, "{late}");
    assert_eq!(late["reason"], "timeout", "{late}");
}

#[test]
fn a_stateless_answer_after_a_request_budget_ends_the_run_with_exit_124() {
    let (code, late) = walk_with_answer_on("walk-request-late", REQUEST_ONE_SECOND, "0", Duration::from_millis(1_200));
    assert_eq!(code, 124, "{late}");
    assert_eq!(late["reason"], "timeout", "{late}");
}

#[test]
fn a_failed_stateless_step_still_returns_the_clock() {
    let saved = saved_dir("failed");
    // The flow does not exist, so the step fails. The caller's clock must come back, or the budget is lost.
    let clock = json!({"started_at": 5, "limit_ms": 1000});
    let request = json!({"flow": "/no/such/program.rein", "clock": clock}).to_string();
    let (code, failed) = rein_with(&saved, &[], &["step", "--stdin"], &request);
    assert_ne!(code, 0, "{failed}");
    assert_eq!(failed["clock"], clock, "{failed}");
    let _ = fs::remove_dir_all(saved);
}

#[test]
fn a_live_run_that_waits_for_input_ends_at_its_budget() {
    use std::process::{Command as Cmd, Stdio};
    let file = program("live", ONE_SECOND);
    let saved = saved_dir("live");
    // The stdin pipe stays open and sends nothing, so only the budget can end the run.
    let mut child = Cmd::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .env("REIN_SAVED_RUNS_DIR", &saved)
        .args(["run", file.to_str().unwrap(), "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(6) {
            child.kill().unwrap();
            let mut out = String::new();
            std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut out).unwrap();
            panic!("the run did not end at its budget; it printed: {out}");
        }
        sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(124));
    drop(child.stdin.take());
    let _ = fs::remove_dir_all(saved);
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}
