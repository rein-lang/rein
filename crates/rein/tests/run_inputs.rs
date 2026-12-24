//! `rein run` takes the same `--input` flags as `rein step`: a live run can start with its inputs.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

const LINK: &str = "https://example.com/pr/1";

const FLOW: &str = "interface Input {\n  /** The link of the pull request. */\n  pr: string;\n}\ninterface Pick {\n  /** Which task runs. */\n  task: \"review\" | \"merge\";\n}\n/** Picks a task for a PR. */\n@timeout(0)\nexport default async function main({ pr }: Input) {\n  /** The task of the pull request. */\n  const pick: Pick = await request(`Pick the task for ${pr}.`);\n  return `Do ${pick.task} on ${pr}.`;\n}\n";

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A temporary flow root with one `main.rein`, removed when dropped.
struct Flow {
    root: PathBuf,
}

impl Flow {
    fn new() -> Flow {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("rein-run-inputs-{}-{nanos}-{n}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("main.rein"), FLOW).unwrap();
        Flow { root }
    }
}

impl Drop for Flow {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// `rein run --root <flow> --json <extra>` with no stdin: the run waits at its first step.
fn run_in(flow: &Flow, extra: &[&str]) -> Output {
    let root = flow.root.to_str().unwrap().to_string();
    let mut args = vec!["run", "--root", root.as_str(), "--json"];
    args.extend_from_slice(extra);
    Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

/// The first step line of a run, as JSON.
fn first_step(out: &Output) -> Value {
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text.lines().next().unwrap_or_else(|| panic!("no step printed: {}", String::from_utf8_lossy(&out.stderr)));
    serde_json::from_str(line).unwrap_or_else(|e| panic!("step is not JSON ({e}): {line}"))
}

#[test]
fn run_accepts_an_input_flag_as_step_does() {
    let flow = Flow::new();
    let out = run_in(&flow, &["--input", &format!("pr={LINK}")]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!stderr.contains("unexpected argument"), "{stderr}");
    let step = first_step(&out);
    assert_eq!(step["kind"], "request", "{step}");
    assert!(step["instruction"].as_str().unwrap().contains(LINK), "{step}");
}

#[test]
fn run_without_its_input_reports_the_missing_input() {
    let flow = Flow::new();
    let out = run_in(&flow, &[]);
    let step = first_step(&out);
    assert_eq!(step["kind"], "error", "{step}");
    assert_eq!(step["message"], "missing input `pr` (The link of the pull request.); give it with --input pr=<value> (CLI), or as \"inputs\": {\"pr\": \"<value>\"} (MCP, --stdin)", "{step}");
}

#[test]
fn run_refuses_an_input_given_twice() {
    let flow = Flow::new();
    let out = run_in(&flow, &["--input", &format!("pr={LINK}"), "--input", "pr=other"]);
    let step = first_step(&out);
    assert_eq!(step["kind"], "error", "{step}");
    assert_eq!(step["message"], "input `pr` set twice", "{step}");
}
