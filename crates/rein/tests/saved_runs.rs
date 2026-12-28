//! `rein start`, `answer`, `status`, `stop` and `runs`: a run kept in a file, so each call sends only its new answer.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rein-saved-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The `rein` command in the examples folder, with saved runs in `saved`.
fn command(saved: &Path) -> Command {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").canonicalize().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rein"));
    command
        .env("REIN_RUNS_DIR", "")
        .env("REIN_SAVED_RUNS_DIR", saved)
        .env("REIN_HOME", examples.join("no-user-programs"))
        .env("REIN_SYSTEM_DIRS", "")
        .current_dir(&examples);
    command
}

/// Runs `rein` in the examples folder, with saved runs in `saved`.
fn rein(saved: &Path, args: &[&str]) -> (i32, Value) {
    let out: Output = command(saved).args(args).output().unwrap();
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
    let verbose_run = verbose_start["run"].as_str().unwrap().to_string();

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

    // Two runs are saved. The verbose start came second, so it is the newest and comes first.
    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0);
    assert_eq!(listed[0]["run"], verbose_run.as_str(), "{listed}");
    assert_eq!(listed[1]["run"], run.as_str(), "{listed}");
    assert_eq!(listed[1]["program"], "pr-handling", "{listed}");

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
    // One run file and its copy of the program. No lock file or temp file is left.
    let leftovers: Vec<_> = std::fs::read_dir(&saved).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(leftovers.len(), 2, "{leftovers:?}");
}

/// Copies a program folder, so a test can remove it the way a reinstall replaces it.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

// Issue #357: a run steps from the copy it took at start, so a reinstall of its program does not break it.
#[test]
fn a_reinstalled_program_does_not_change_a_run() {
    let saved = scratch("reinstall");
    let install = scratch("reinstall-program");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/rein/pr-handling"), &install);
    let main = install.join("main.rein");
    let (code, start) = rein(&saved, &["start", main.to_str().unwrap(), "--input", "pr=https://github.com/o/r/pull/1"]);
    assert_eq!(code, 2, "{start}");
    let run = start["run"].as_str().unwrap().to_string();
    let (code, next) = rein(&saved, &["answer", &run, "main.draft=no"]);
    assert_eq!(code, 2, "{next}");

    // The install is replaced between two steps.
    std::fs::remove_dir_all(&install).unwrap();
    let (_, step) = rein(&saved, &["answer", &run, "main.task=review"]);
    assert_ne!(step["kind"], "error", "{step}");
    assert!(!step["message"].as_str().unwrap_or_default().contains("changed"), "{step}");
    let (_, status) = rein(&saved, &["status", &run]);
    assert_ne!(status["kind"], "error", "{status}");
    let (code, stopped) = rein(&saved, &["stop", &run]);
    assert_eq!((code, stopped["stopped"].as_bool()), (0, Some(true)), "{stopped}");
    assert!(std::fs::read_dir(&saved).unwrap().flatten().next().is_none(), "the run copy is removed with the run");
}

// A schema import binds from its `.schema.json` file on every load, so the copy must hold that file too.
#[test]
fn a_reinstalled_schema_program_still_reads_its_schema() {
    let saved = scratch("reinstall-schema");
    let install = scratch("reinstall-schema-program");
    std::fs::create_dir_all(&install).unwrap();
    let main = "import { Ticket } from \"./ticket.schema\";\n\ninterface Input {\n  /** The ticket to fix. */\n  ticket: Ticket;\n  /** Is it urgent? */\n  urgent: boolean;\n}\n/** Entry. */\n@timeout(0)\nexport default function main({ ticket, urgent }: Input) {\n  if (urgent) {\n    return `Hurry ${ticket}.`;\n  }\n\n  return `Fix ${ticket}.`;\n}\n";
    let schema = "{ \"title\": \"Ticket\", \"type\": \"string\", \"pattern\": \"^[A-Z]+-[0-9]+$\", \"maxLength\": 20 }";
    std::fs::write(install.join("main.rein"), main).unwrap();
    std::fs::write(install.join("ticket.schema.json"), schema).unwrap();
    let program = install.join("main.rein");
    let (code, start) = rein(&saved, &["start", program.to_str().unwrap(), "--input", "ticket=ABC-123"]);
    assert_eq!(code, 2, "{start}");
    let run = start["run"].as_str().unwrap().to_string();

    std::fs::remove_dir_all(&install).unwrap();
    let (code, next) = rein(&saved, &["answer", &run, "main.urgent=no"]);
    assert_eq!((code, next["kind"].as_str()), (0, Some("done")), "{next}");
}

/// A linked program that a run hands off to: one function that answers with its `pr`.
fn linked_program(home: &Path, text: &str) {
    let dir = home.join("pr-handling");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.rein"), text).unwrap();
    std::fs::write(dir.join("rein.json"), r#"{"entry":"main.rein"}"#).unwrap();
}

/// Runs `rein` with `home` as the user programs folder, and runs saved in `saved`.
fn rein_in(home: &Path, saved: &Path, args: &[&str]) -> (i32, Value) {
    let out: Output = Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .env("REIN_SAVED_RUNS_DIR", saved)
        .env("REIN_HOME", home)
        .env("REIN_SYSTEM_DIRS", home.join("none"))
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let value = serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"));
    (out.status.code().unwrap_or(-1), value)
}

#[test]
fn a_linked_program_reinstalled_mid_run_keeps_the_version_the_run_started_with() {
    let home = scratch("reinstall-home");
    let saved = scratch("reinstall-saved");
    let caller = "import { main as prHandling } from \"pr-handling\";\n\n/** Handler. */\n@timeout(0)\nexport default function main(\n  /** The PR link. */\n  pr: string,\n) {\n  return prHandling(pr=pr);\n}\n";
    std::fs::create_dir_all(home.join("handler")).unwrap();
    std::fs::write(home.join("handler/main.rein"), caller).unwrap();
    std::fs::write(home.join("handler/rein.json"), r#"{"entry":"main.rein"}"#).unwrap();
    linked_program(&home, "interface Input {\n  /** The PR link. */\n  pr: string;\n  /** Is it a draft? */\n  draft: boolean;\n}\n/** Handle a PR. */\n@timeout(0)\nexport default function main({ pr, draft }: Input) {\n  if (draft) {\n    return `Skip ${pr}.`;\n  }\n  return `Handle ${pr}.`;\n}\n");

    let (code, start) = rein_in(&home, &saved, &["start", "handler", "--input", "pr=u/1"]);
    assert_eq!(code, 2, "{start}");
    let run = start["run"].as_str().unwrap().to_string();
    let key = start["key"].as_str().unwrap().to_string();
    assert!(key.starts_with("@pr-handling/"), "{start}");

    // The program is reinstalled between the two steps.
    linked_program(&home, "interface Input {\n  /** The PR link. */\n  pr: string;\n  /** Is it a draft? */\n  draft: boolean;\n}\n/** Handle a PR. */\n@timeout(0)\nexport default function main({ pr, draft }: Input) {\n  if (draft) {\n    return `Skip ${pr}.`;\n  }\n  return `Changed ${pr}.`;\n}\n");

    let (_, next) = rein_in(&home, &saved, &["answer", &run, &format!("{key}=false")]);
    assert_eq!(next["kind"], "done", "{next}");
    assert_eq!(next["instruction"], "Handle u/1.", "{next}");
}

// A schema in a folder the loader skips (a nested flow folder) is read by its import path, so the copy must hold it.
#[test]
fn a_schema_in_a_skipped_folder_is_copied_with_the_run() {
    let saved = scratch("skipped-schema");
    let install = scratch("skipped-schema-program");
    std::fs::create_dir_all(install.join("sub")).unwrap();
    std::fs::write(install.join("sub/main.rein"), "@timeout(0)\nexport default function main() {\n  return \"sub\";\n}\n").unwrap();
    let main = "import { Ticket } from \"./sub/ticket.schema\";\n\ninterface Input {\n  /** The ticket to fix. */\n  ticket: Ticket;\n  /** Is it urgent? */\n  urgent: boolean;\n}\n/** Entry. */\n@timeout(0)\nexport default function main({ ticket, urgent }: Input) {\n  if (urgent) {\n    return `Hurry ${ticket}.`;\n  }\n\n  return `Fix ${ticket}.`;\n}\n";
    let schema = "{ \"title\": \"Ticket\", \"type\": \"string\", \"pattern\": \"^[A-Z]+-[0-9]+$\", \"maxLength\": 20 }";
    std::fs::write(install.join("main.rein"), main).unwrap();
    std::fs::write(install.join("sub/ticket.schema.json"), schema).unwrap();
    let program = install.join("main.rein");
    let (code, start) = rein(&saved, &["start", program.to_str().unwrap(), "--input", "ticket=ABC-123"]);
    assert_eq!(code, 2, "{start}");
    let run = start["run"].as_str().unwrap().to_string();

    std::fs::remove_dir_all(&install).unwrap();
    let (code, next) = rein(&saved, &["answer", &run, "main.urgent=no"]);
    assert_eq!((code, next["kind"].as_str()), (0, Some("done")), "{next}");
}

// A run saved before budgets has a copy with no `@timeout` on its entry. It still answers, with no limit.
#[test]
fn a_run_saved_before_budgets_still_answers() {
    let saved = scratch("before-budgets");
    let (code, start) = rein(&saved, &["start", "rein/support-ticket/main.rein", "--input", "category=billing"]);
    assert_eq!(code, 2, "{start}");
    let run = start["run"].as_str().unwrap().to_string();

    let copy = saved.join(format!("{run}.program/main.rein"));
    let text = std::fs::read_to_string(&copy).unwrap();
    std::fs::write(&copy, text.replace("@timeout(\"10m\")\n", "")).unwrap();
    let (code, next) = rein(&saved, &["answer", &run, "main.vip=false"]);
    assert_eq!((code, next["kind"].as_str()), (2, Some("question")), "{next}");
}

/// Starts a `pr-handling` run and returns its id. Sleeps first, so each start has its own millisecond.
fn start_run(saved: &Path) -> String {
    std::thread::sleep(std::time::Duration::from_millis(5));
    let (code, start) = rein(saved, &["start", "pr-handling", "--input", "pr=https://github.com/o/r/pull/1"]);
    assert_eq!(code, 2, "{start}");
    start["run"].as_str().unwrap().to_string()
}

#[test]
fn runs_with_a_limit_shows_only_the_newest_runs_newest_first() {
    let saved = scratch("limit");
    let first = start_run(&saved);
    let second = start_run(&saved);
    let third = start_run(&saved);

    let (code, listed) = rein(&saved, &["runs", "--limit", "2"]);
    assert_eq!(code, 0, "{listed}");
    assert_eq!(listed.as_array().unwrap().len(), 2, "{listed}");
    assert_eq!(listed[0]["run"], third.as_str(), "{listed}");
    assert_eq!(listed[1]["run"], second.as_str(), "{listed}");

    let (_, all) = rein(&saved, &["runs", "--limit", "3"]);
    assert_eq!(all.as_array().unwrap().len(), 3, "{all}");
    assert_eq!(all[2]["run"], first.as_str(), "{all}");
}

/// Copies a saved run's file and program folder under a new id.
fn copy_run(saved: &Path, from: &str, to: &str) {
    std::fs::copy(saved.join(format!("{from}.json")), saved.join(format!("{to}.json"))).unwrap();
    copy_dir(&saved.join(format!("{from}.program")), &saved.join(format!("{to}.program")));
}

#[test]
fn runs_by_default_shows_the_newest_twenty_of_a_big_store() {
    let saved = scratch("big");
    let original = start_run(&saved);
    // A copy of the run under a new id. Its time is far in the future, so it is newest.
    let base: u128 = 0x7000_0000_0000;
    for i in 0..100u128 {
        copy_run(&saved, &original, &format!("run-{:x}-1-0", base + i));
    }

    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0, "{listed}");
    let runs = listed.as_array().unwrap();
    assert_eq!(runs.len(), 20, "{listed}");
    assert_eq!(runs[0]["run"], format!("run-{:x}-1-0", base + 99).as_str(), "{listed}");
    assert_eq!(runs[19]["run"], format!("run-{:x}-1-0", base + 80).as_str(), "{listed}");
}

// Each older run is a named pipe with no writer. Opening one blocks, so a listing that opens it never ends.
#[cfg(unix)]
#[test]
fn runs_opens_only_the_newest_twenty_of_a_hundred_and_twenty_runs() {
    let saved = scratch("open-newest");
    let original = start_run(&saved);
    // Nineteen copies under newer ids. With the original, the newest twenty are all openable.
    let base: u128 = 0x7000_0000_0000;
    for i in 0..19u128 {
        copy_run(&saved, &original, &format!("run-{:x}-1-0", base + i));
    }
    // A hundred older runs, each a named pipe. Their times are older than the original, so they are not in the newest twenty.
    let pipes: Vec<PathBuf> = (1..=100u128).map(|i| saved.join(format!("run-{i:x}-1-0.json"))).collect();
    let made = Command::new("mkfifo").args(&pipes).status().unwrap();
    assert!(made.success(), "mkfifo failed");

    let mut child = command(&saved).arg("runs").stdout(std::process::Stdio::null()).spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`rein runs` did not end in 60 s: an older run was opened");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0, "{listed}");
    assert_eq!(listed.as_array().unwrap().len(), 20, "{listed}");
}

#[test]
fn an_older_run_does_not_fill_the_place_of_a_newer_run_that_does_not_open() {
    let saved = scratch("unopened");
    let older = start_run(&saved);
    let middle = start_run(&saved);
    let newest = start_run(&saved);
    for run in [&middle, &newest] {
        std::fs::write(saved.join(format!("{run}.json")), "not json").unwrap();
    }

    let (code, listed) = rein(&saved, &["runs", "--limit", "2"]);
    assert_eq!(code, 0, "{listed}");
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    for (entry, run) in listed.iter().zip([&newest, &middle]) {
        assert_eq!(entry["kind"], "error", "{entry}");
        assert_eq!(entry["run"], run.as_str(), "{entry}");
        let message = entry["message"].as_str().unwrap_or_default();
        assert!(message.contains("deletes the run and its answers for good"), "{entry}");
    }

    let (_, one_more) = rein(&saved, &["runs", "--limit", "3"]);
    assert_eq!(one_more.as_array().unwrap().len(), 3, "{one_more}");
    assert_eq!(one_more[2]["kind"], "question", "{one_more}");
    assert_eq!(one_more[2]["run"], older.as_str(), "{one_more}");
}

/// Runs `rein` in the examples folder and returns its exit code, its stdout and its stderr.
fn rein_streams(saved: &Path, args: &[&str]) -> (i32, String, String) {
    let out: Output = command(saved).args(args).output().unwrap();
    let code = out.status.code().unwrap_or(-1);
    (code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn runs_with_a_limit_that_leaves_runs_out_writes_a_notice_to_stderr() {
    let saved = scratch("notice");
    for _ in 0..3 {
        start_run(&saved);
    }

    let (code, stdout, stderr) = rein_streams(&saved, &["runs", "--limit", "1"]);
    assert_eq!(code, 0, "{stderr}");
    let listed: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {stdout}"));
    assert_eq!(listed.as_array().unwrap().len(), 1, "{stdout}");
    assert!(stderr.contains("notice: 2 older saved runs are not shown"), "{stderr}");

    let (code, stdout, stderr) = rein_streams(&saved, &["runs", "--limit", "3"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(serde_json::from_str::<Value>(stdout.trim()).unwrap().as_array().unwrap().len(), 3, "{stdout}");
    assert!(!stderr.contains("not shown"), "{stderr}");
}

#[test]
fn a_notice_suggests_twice_the_limit_not_the_total() {
    let saved = scratch("notice-twice");
    let original = start_run(&saved);
    // Twenty-four copies under newer ids: twenty-five runs in all.
    let base: u128 = 0x7000_0000_0000;
    for i in 0..24u128 {
        copy_run(&saved, &original, &format!("run-{:x}-1-0", base + i));
    }

    let (code, stdout, stderr) = rein_streams(&saved, &["runs", "--limit", "10"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(serde_json::from_str::<Value>(stdout.trim()).unwrap().as_array().unwrap().len(), 10, "{stdout}");
    assert!(
        stderr.contains("notice: 15 older saved runs are not shown; a higher limit shows more, such as 20 (rein runs --limit 20, or the limit argument of rein_list). A high limit can be slow."),
        "{stderr}"
    );
}

#[test]
fn a_run_file_that_cannot_be_read_is_an_error_entry_about_the_read() {
    let saved = scratch("unreadable");
    let run = start_pr(&saved);
    // A folder in place of the run file: the name exists, but the file cannot be read.
    let file = saved.join(format!("{run}.json"));
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();

    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0, "{listed}");
    let entry = listed.as_array().unwrap().iter().find(|e| e["run"] == run.as_str()).unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(entry["kind"], "error", "{listed}");
    let message = entry["message"].as_str().unwrap_or_default();
    assert!(message.contains("cannot read run"), "{listed}");
    assert!(!message.contains("unknown run"), "{listed}");
}

#[test]
fn a_run_whose_program_copy_is_gone_is_an_error_entry_with_its_program_and_clock() {
    let saved = scratch("program-gone");
    let run = start_pr(&saved);
    // The run file opens, but its copy of the program is removed: the run cannot load.
    std::fs::remove_dir_all(saved.join(format!("{run}.program"))).unwrap();

    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0, "{listed}");
    let entry = listed.as_array().unwrap().iter().find(|e| e["run"] == run.as_str()).unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(entry["kind"], "error", "{listed}");
    assert_eq!(entry["program"], "pr-handling", "{listed}");
    assert!(entry.get("clock").is_some(), "{listed}");
}

#[test]
fn runs_with_a_negative_limit_is_refused_with_a_plain_message() {
    let saved = scratch("negative-limit");
    for args in [&["runs", "--limit", "-1"][..], &["runs", "--limit=-1"][..]] {
        let (code, stdout, stderr) = rein_streams(&saved, args);
        assert_ne!(code, 0, "{args:?}: {stdout}");
        assert!(stderr.contains("must be a whole number, 0 or more"), "{args:?}: {stderr}");
    }
}

#[test]
fn runs_with_a_limit_that_is_not_a_number_says_it_must_be_a_whole_number() {
    let saved = scratch("limit-text");
    let (code, stdout, stderr) = rein_streams(&saved, &["runs", "--limit", "x"]);
    assert_ne!(code, 0, "{stdout}");
    assert!(stderr.contains("must be a whole number, 0 or more"), "{stderr}");
}

#[test]
fn runs_with_a_limit_too_big_for_a_count_says_or_less() {
    let saved = scratch("limit-big");
    let (code, stdout, stderr) = rein_streams(&saved, &["runs", "--limit", "99999999999999999999999"]);
    assert_ne!(code, 0, "{stdout}");
    assert!(stderr.contains("or less"), "{stderr}");
}

#[test]
fn runs_in_a_saved_runs_folder_that_is_a_file_is_an_error() {
    let saved = scratch("store-file");
    std::fs::write(&saved, "not a folder").unwrap();
    let (code, stdout, stderr) = rein_streams(&saved, &["runs"]);
    std::fs::remove_file(&saved).unwrap();
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("cannot read the saved runs in"), "{stderr}");
}

#[test]
fn runs_in_a_saved_runs_folder_that_does_not_exist_is_an_empty_list() {
    let saved = scratch("store-missing");
    let (code, listed) = rein(&saved, &["runs"]);
    assert_eq!(code, 0, "{listed}");
    assert_eq!(listed, serde_json::json!([]));
}

#[test]
fn stop_of_a_run_file_that_is_a_folder_says_it_cannot_be_removed() {
    let saved = scratch("stop-folder");
    let run = start_pr(&saved);
    // A folder in place of the run file: the name exists, but the file cannot be removed.
    let file = saved.join(format!("{run}.json"));
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();

    let (code, stopped) = rein(&saved, &["stop", &run]);
    assert_ne!(code, 0, "{stopped}");
    let message = stopped["message"].as_str().unwrap_or_default();
    assert!(message.contains("cannot remove run"), "{stopped}");
    assert!(!message.contains("unknown run"), "{stopped}");
}
