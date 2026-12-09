//! `rein start`, `answer`, `status`, `stop` and `runs`: a run kept in a file, so each call sends only its new answer.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rein-saved-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Runs `rein` in the examples folder, with saved runs in `saved`.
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

#[test]
fn a_run_keeps_its_inputs_and_answers_between_calls() {
    let saved = scratch("keeps");
    let pr = "https://github.com/o/r/pull/1";

    let (code, start) = rein(&saved, &["start", "pr-handling", "--input", &format!("pr={pr}")]);
    assert_eq!(code, 2, "{start}");
    assert_eq!(start["key"], "main.draft", "{start}");
    assert!(start.get("answers").is_none() && start.get("trace").is_none(), "{start}");
    let (_, verbose_start) = rein(&saved, &["start", "pr-handling", "--input", &format!("pr={pr}"), "--verbose"]);
    assert!(verbose_start["answers"].is_object(), "{verbose_start}");
    let run = start["run"].as_str().unwrap().to_string();

    // The second call sends only its answer. The `pr` input is not sent again.
    let (code, next) = rein(&saved, &["answer", &run, "main.draft=no"]);
    assert_eq!(code, 2, "{next}");
    assert_eq!(next["key"], "main.task", "{next}");
    assert!(next.get("answers").is_none() && next.get("trace").is_none(), "{next}");

    let (_, verbose_next) = rein(&saved, &["answer", &run, "--verbose", "main.nothing=x"]);
    assert_eq!(verbose_next["kind"], "error", "{verbose_next}");

    let (code, status) = rein(&saved, &["status", &run, "--verbose"]);
    assert_eq!(code, 2, "{status}");
    assert_eq!(status["key"], "main.task", "{status}");
    assert_eq!(status["answers"]["main.draft"], "no", "{status}");
    let (_, small) = rein(&saved, &["status", &run]);
    assert!(small.get("answers").is_none() && small.get("trace").is_none(), "{small}");

    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0);
    assert_eq!(listed[0]["run"], run.as_str(), "{listed}");
    assert_eq!(listed[0]["program"], "pr-handling", "{listed}");

    let (code, stopped) = rein(&saved, &["stop", &run]);
    assert_eq!(code, 0, "{stopped}");
    assert_eq!(stopped["stopped"], true);
    let (code, gone) = rein(&saved, &["status", &run]);
    assert_eq!(code, 1, "{gone}");
    assert_eq!(gone["kind"], "error", "{gone}");
}

#[test]
fn a_wrong_answer_saves_nothing_and_the_run_waits_on_the_same_key() {
    let saved = scratch("wrong");
    let pr = "https://github.com/o/r/pull/2";
    let (_, start) = rein(&saved, &["start", "pr-handling", "--input", &format!("pr={pr}")]);
    let run = start["run"].as_str().unwrap().to_string();
    rein(&saved, &["answer", &run, "main.draft=no"]);

    let (code, bad) = rein(&saved, &["answer", &run, "main.task=bogus"]);
    assert_eq!(code, 1, "{bad}");
    assert_eq!(bad["kind"], "error", "{bad}");

    let (_, status) = rein(&saved, &["status", &run, "--verbose"]);
    assert_eq!(status["key"], "main.task", "a bad answer must not move the run: {status}");
    assert!(status["answers"].get("main.task").is_none(), "{status}");
}

#[test]
fn runs_leaves_out_answers_and_trace_like_the_other_commands() {
    let saved = scratch("runs-lean");
    let pr = "https://github.com/o/r/pull/3";
    let (_, start) = rein(&saved, &["start", "pr-handling", "--input", &format!("pr={pr}")]);
    let run = start["run"].as_str().unwrap().to_string();
    rein(&saved, &["answer", &run, "main.draft=no"]);

    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0, "{listed}");
    let first = &listed[0];
    assert!(first.get("answers").is_none() && first.get("trace").is_none(), "{listed}");
    assert_eq!(first["run"], run.as_str(), "{listed}");
    assert!(first.get("key").is_some(), "{listed}");
    assert_eq!(first["program"], "pr-handling", "{listed}");

    let (code, stopped) = rein(&saved, &["stop", &run]);
    assert_eq!(code, 0, "{stopped}");
}

#[test]
fn a_run_id_that_leaves_the_folder_is_refused() {
    let saved = scratch("path");
    let (code, out) = rein(&saved, &["status", "../escape"]);
    assert_eq!(code, 1, "{out}");
    assert!(out["message"].as_str().unwrap().contains("invalid run id"), "{out}");
}

/// The run id of a started `pr-handling` run.
fn start_pr(saved: &Path) -> String {
    let (_, start) = rein(saved, &["start", "pr-handling", "--input", "pr=https://github.com/o/r/pull/1"]);
    start["run"].as_str().unwrap().to_string()
}

#[test]
fn concurrent_answers_to_one_key_let_exactly_one_win() {
    let saved = scratch("concurrent");
    let run = start_pr(&saved);
    let outcomes: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let (saved, run) = (&saved, &run);
                scope.spawn(move || rein(saved, &["answer", run, if i % 2 == 0 { "main.draft=yes" } else { "main.draft=no" }]).1)
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    // Without the lock, several read the same file and each writes its own answer.
    // The winner may end the run, so a loser is any error step: "given twice" or "the run has ended".
    let losers = outcomes.iter().filter(|o| o["kind"] == "error").count();
    assert_eq!(losers, 7, "{outcomes:?}");
    let leftovers: Vec<_> = std::fs::read_dir(&saved).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(leftovers.len(), 1, "{leftovers:?}");
}

#[test]
fn a_changed_program_digest_is_an_error_on_status_and_answer() {
    let saved = scratch("digest");
    let run = start_pr(&saved);
    let path = saved.join(format!("{run}.json"));
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(!file["digest"].as_str().unwrap().is_empty(), "{file}");
    file["digest"] = "0000000000000000".into();
    std::fs::write(&path, file.to_string()).unwrap();
    for args in [vec!["status", &run], vec!["answer", &run, "main.draft=no"]] {
        let (code, step) = rein(&saved, &args);
        assert_eq!((code, step["kind"].as_str()), (1, Some("error")), "{step}");
        assert!(step["message"].as_str().unwrap().contains("program changed"), "{step}");
    }
}

// Issue #652: a program update keeps the answers the new program still takes, so the agent does not redo them.
#[test]
fn a_changed_program_keeps_the_answers_it_still_takes() {
    let saved = scratch("keep-answers");
    let run = start_pr(&saved);
    rein(&saved, &["answer", &run, "main.draft=no"]);
    let path = saved.join(format!("{run}.json"));
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    file["digest"] = "0000000000000000".into();
    std::fs::write(&path, file.to_string()).unwrap();
    let (code, step) = rein(&saved, &["status", &run]);
    assert_eq!((code, step["kind"].as_str()), (1, Some("error")), "{step}");
    let message = step["message"].as_str().unwrap();
    let restarted = message.split("restarted as run `").nth(1).and_then(|rest| rest.split('`').next()).unwrap().to_string();
    assert!(restarted.starts_with(&format!("{run}-restart-")), "{step}");
    let (_, status) = rein(&saved, &["status", &restarted]);
    assert_eq!(status["key"], "main.task", "main.draft was answered before the update: {status}");
}
