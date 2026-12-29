//! Runs the built `rein` binary against the examples and a broken temp project.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Repository root: the examples live here, and commands run from here.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn rein(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(args)
        .current_dir(repo())
        .output()
        .unwrap()
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap()
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

#[test]
fn check_examples_have_no_errors() {
    for example in ["examples/rein/merge-pr", "examples/rein/incident-triage", "examples/rein/support-ticket"] {
        let out = rein(&["check", example]);
        assert_eq!(code(&out), 0, "{example}: {}", String::from_utf8_lossy(&out.stdout));
    }
}

#[test]
fn eval_without_function_runs_main() {
    let out = rein(&["eval", "--root", "examples/rein/merge-pr", "--json"]);
    assert_eq!(code(&out), 2);
    let v = json(&out);
    assert_eq!(v["kind"], "need_input");
    assert_eq!(v["input"]["name"], "task");
    assert_eq!(v["input"]["options"], serde_json::json!(["merge", "security review"]));
}

#[test]
fn eval_merge_task_returns_ref_to_merge_pr() {
    let out = rein(&["eval", "--root", "examples/rein/merge-pr", "--set", "task=merge", "--json"]);
    assert_eq!(code(&out), 0);
    let v = json(&out);
    assert_eq!(v["kind"], "ref");
    assert_eq!(v["function"], "merge_pr");
    assert_eq!(v["description"], "Decide whether a pull request can be merged.");
    assert_eq!(v["inputs"][0]["name"], "docs_only");
    assert_eq!(v["inputs"][0]["description"], "Does the PR change only documentation files?");
    assert_eq!(v["inputs"][0]["type"], "boolean");
    assert_eq!(v["inputs"][1]["type"], "union");
}

#[test]
fn eval_merge_pr_without_input_asks_for_it() {
    let out = rein(&["eval", "merge_pr", "--root", "examples/rein/merge-pr", "--json"]);
    assert_eq!(code(&out), 2);
    let v = json(&out);
    assert_eq!(v["kind"], "need_input");
    assert_eq!(v["input"]["name"], "docs_only");
    assert_eq!(v["input"]["type"], "boolean");
}

#[test]
fn eval_with_docs_only_returns_approved() {
    let out = rein(&["eval", "merge_pr", "--root", "examples/rein/merge-pr", "--set", "docs_only=yes", "--json"]);
    assert_eq!(code(&out), 0);
    assert_eq!(json(&out), serde_json::json!({"kind": "text", "value": "approved"}));
}

#[test]
fn eval_red_ci_returns_ref_to_the_project_path() {
    let out = rein(&[
        "eval", "merge_pr", "--root", "examples/rein/merge-pr", "--set", "docs_only=no", "--set", "ci=red", "--json",
    ]);
    assert_eq!(code(&out), 0);
    let v = json(&out);
    assert_eq!(v["kind"], "ref");
    assert_eq!(v["function"], "merge_pr/fix");
    assert_eq!(v["inputs"][0]["name"], "fix_pushed");
}

#[test]
fn eval_request_prints_its_exact_answer_key() {
    let out = rein(&["eval", "faq", "--root", "examples/rein/support-ticket", "--set", "article_found=yes"]);
    assert_eq!(code(&out), 3);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("then answer: faq.solved: boolean"), "{stdout}");
    assert!(stdout.contains("answer `faq.solved` with a bare value: true or false"), "{stdout}");

    let out = rein(&["eval", "faq", "--root", "examples/rein/support-ticket", "--set", "article_found=yes", "--json"]);
    assert_eq!(json(&out)["key"], "faq.solved");
    assert_eq!(json(&out)["answer"], "answer `faq.solved` with a bare value: true or false");
}

#[test]
fn describe_defaults_to_main() {
    let out = rein(&["describe", "--root", "examples/rein/merge-pr"]);
    assert_eq!(code(&out), 0);
    let v = json(&out);
    assert_eq!(v["name"], "main");
    assert_eq!(v["inputs"][0]["name"], "task");
}

#[test]
fn describe_shows_a_string_default() {
    let root = temp_dir("describe-default");
    fs::write(root.join("main.rein"), "interface Input {\n  /** Note? */\n  note: string = \"-\";\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ note }: Input) {\n  return `Note ${note}.`;\n}\n").unwrap();

    let out = rein(&["describe", "--root", root.to_str().unwrap()]);
    assert_eq!(code(&out), 0);
    assert_eq!(json(&out)["inputs"][0]["default"], "-");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn describe_prints_schema() {
    let out = rein(&["describe", "merge_pr", "--root", "examples/rein/merge-pr"]);
    assert_eq!(code(&out), 0);
    let v = json(&out);
    assert_eq!(v["name"], "merge_pr");
    assert_eq!(v["inputs"].as_array().unwrap().len(), 2);
    assert_eq!(v["inputs"][1]["type"], "union");
    assert_eq!(v["inputs"][1]["options"], serde_json::json!(["green", "red", "pending"]));
}

#[test]
fn check_reports_errors_in_broken_project() {
    let root = temp_dir("broken");
    fs::write(root.join("main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return @./bad;\n}\n").unwrap();
    fs::write(root.join("bad.rein"), "/** x */\nexport default function bad() {\n  return @./gone;\n}\n").unwrap();

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("error: cannot find function `@./gone`"), "{stdout}");

    let out = rein(&["check", root.join("bad.rein").to_str().unwrap()]);
    assert_eq!(code(&out), 1);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn check_applies_the_function_line_limit() {
    // 41 lines: the header, 38 comment lines, the return and the closing brace.
    let root = temp_dir("lines");
    let text = format!("/** Entry. */\n@timeout(0)\nexport default function main() {{\n{}  return `done`;\n}}\n", "  // a step\n".repeat(38));
    fs::write(root.join("main.rein"), &text).unwrap();
    let main = root.join("main.rein");

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("main.rein:3:1: error: function `main` has 41 lines; the limit is 40."),
        "{stdout}"
    );
    assert_eq!(code(&rein(&["check", main.to_str().unwrap()])), 1);

    fs::write(root.join("rein.json"), r#"{"maxFunctionLines": 60}"#).unwrap();
    assert_eq!(code(&rein(&["check", root.to_str().unwrap()])), 0);
    assert_eq!(code(&rein(&["check", main.to_str().unwrap()])), 0);

    fs::write(root.join("rein.json"), r#"{"maxFunctionLines": 0}"#).unwrap();
    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("rein.json:1:1: error: `maxFunctionLines` in rein.json must be a positive integer"), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

/// A program of `ifs` branches in `main.rein` and 10 `case` branches in `other.rein`, one of them with two labels.
fn write_branches(root: &Path, ifs: usize) {
    let body = "  if (a) { return `x`; }\n\n".repeat(ifs);
    let main = format!("import {{ other }} from \"./other\";\n\n/** Entry. */\n@timeout(0)\nexport default function main(\n  /** A. */\n  a: boolean,\n) {{\n{body}  return other;\n}}\n");
    let labels: String = (0..11).map(|i| format!("  | \"v{i}\"\n")).collect();
    let cases: String = (1..10).map(|i| format!("    case \"v{i}\": return `r`;\n")).collect();
    let other = format!("/** Other. */\nexport default function other(\n  /** K. */\n  k:\n{labels},\n) {{\n  switch (k) {{\n    case \"v0\": case \"v10\": return `r`;\n{cases}  }}\n}}\n");
    fs::write(root.join("main.rein"), main).unwrap();
    fs::write(root.join("other.rein"), other).unwrap();
}

#[test]
fn check_applies_the_branch_limit_and_the_program_still_runs() {
    let root = temp_dir("branches");
    let path = root.to_str().unwrap();

    write_branches(&root, 10);
    let out = rein(&["check", path]);
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stdout));

    write_branches(&root, 11);
    let main = root.join("main.rein");
    for scope in [path, main.to_str().unwrap()] {
        let out = rein(&["check", scope]);
        assert_eq!(code(&out), 1);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("main.rein:5:1: error: the program has 21 branches of logic; the limit is 20."), "{stdout}");
        assert!(stdout.contains(" [branch-limit]\n"), "{stdout}");
        assert_eq!(stdout.matches(": error: ").count(), 1, "{stdout}");
    }

    // An entry that names no file does not hide the limit without a word.
    fs::write(root.join("rein.json"), r#"{"entry": "gone.rein"}"#).unwrap();
    let out = rein(&["check", path]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("rein.json:1:1: error: `entry` in rein.json names `gone.rein`"), "{stdout}");
    assert!(stdout.contains(" [missing-entry]\n"), "{stdout}");
    let out = rein(&["eval", "main", "--root", path, "--set", "a=yes", "--json"]);
    assert_eq!(code(&out), 0, "eval does not need the entry: {}", String::from_utf8_lossy(&out.stdout));
    fs::remove_file(root.join("rein.json")).unwrap();

    // The branch error keeps its place among the rows of the other files.
    let broken = root.join("zed.rein");
    fs::write(&broken, "nonsense\n").unwrap();
    let out = rein(&["check", path]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let branches = stdout.find("branches of logic").expect("the branch error");
    assert!(branches < stdout.find("zed.rein:").expect("the error of zed.rein"), "{stdout}");
    fs::remove_file(&broken).unwrap();

    let out = rein(&["step", "--root", path, "--json"]);
    assert_eq!(code(&out), 2, "{}", String::from_utf8_lossy(&out.stdout));
    assert_eq!(json(&out)["key"], "main.a");

    let out = rein(&["eval", "main", "--root", path, "--set", "a=yes", "--json"]);
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stdout));

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn check_applies_the_line_length_limit() {
    // Line 4 is `  return "` + 69 letters + `";`: 81 characters.
    let root = temp_dir("width");
    let text = format!("/** Entry. */\n@timeout(0)\nexport default function main() {{\n  return `{}`;\n}}\n", "a".repeat(69));
    fs::write(root.join("main.rein"), &text).unwrap();

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("main.rein:4:81: error: line has 81 characters; the limit is 80."), "{stdout}");

    fs::write(root.join("rein.json"), r#"{"maxLineLength": 120}"#).unwrap();
    assert_eq!(code(&rein(&["check", root.to_str().unwrap()])), 0);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_template_drops_the_shared_indent_of_its_lines() {
    let root = temp_dir("multiline");
    let text = "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `Read the log.\n    Fix the test.`;\n}\n";
    fs::write(root.join("main.rein"), text).unwrap();
    let main = root.join("main.rein");

    let out = rein(&["step", main.to_str().unwrap(), "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(r#""instruction":"Read the log.\nFix the test.""#), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn syntax_error_is_reported_with_its_position() {
    let root = temp_dir("syntax");
    fs::write(root.join("main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  for (;;) { }\n}\n").unwrap();

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("main.rein:4:3: error: Rein has no loops yet"), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn eval_refuses_function_with_errors() {
    let root = temp_dir("refuse");
    fs::write(root.join("main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `ok`;\n}\n").unwrap();
    fs::write(root.join("bad.rein"), "/** x */\nexport default function bad() {\n  return @./gone;\n}\n").unwrap();

    let out = rein(&["eval", "bad", "--root", root.to_str().unwrap(), "--json"]);
    assert_eq!(code(&out), 1);
    assert_eq!(json(&out)["kind"], "error");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn undocumented_function_does_not_run() {
    let root = temp_dir("nodoc");
    fs::write(root.join("main.rein"), "import { bare } from \"./bare\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return bare;\n}\n").unwrap();
    fs::write(root.join("bare.rein"), "// A line comment is not a doc comment.\nexport default function bare() {\n  return `x`;\n}\n").unwrap();
    let message = "missing doc comment on `bare`; put /** description */ right before `export default function`";

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&format!("bare.rein:1:1: error: {message}")), "{stdout}");

    let out = rein(&["eval", "bare", "--root", root.to_str().unwrap(), "--json"]);
    assert_eq!(code(&out), 1);
    assert_eq!(json(&out)["kind"], "error");

    let out = rein(&["step", "--root", root.to_str().unwrap(), "--json"]);
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["kind"], "error");
    assert_eq!(v["diagnostics"][0]["file"], "bare.rein");
    assert_eq!(v["diagnostics"][0]["message"], message);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn missing_main_is_a_project_error() {
    // Not under the system temp dir: `check` walks up to the nearest main.rein, and a stray /tmp/main.rein would win.
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("rein-cli-nomain-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("other.rein"), "/** Other. */\nexport default function other() {\n  return `x`;\n}\n").unwrap();

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    // `rein` runs from the repo and prints paths under it relative to it, as when target/ is in the repo.
    let marker = root.join("main.rein");
    let marker = marker.strip_prefix(repo()).unwrap_or(&marker).display().to_string();
    let expected = format!("{marker}:1:1: error: project has no main.rein; it is the agent's entry point");
    assert!(stdout.contains(&expected) || stdout.contains("rein.toml:1:1: error: project has no main.rein"), "{stdout}");

    let out = rein(&["eval", "--root", root.to_str().unwrap(), "--json"]);
    assert_eq!(code(&out), 1);
    assert_eq!(json(&out)["message"], "project has no main.rein; it is the agent's entry point");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn unreachable_function_is_a_warning() {
    let root = temp_dir("orphan");
    fs::write(root.join("main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `ok`;\n}\n").unwrap();
    fs::write(root.join("orphan.rein"), "/** Orphan. */\nexport default function orphan() {\n  return `x`;\n}\n").unwrap();

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 0);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("warning: `orphan` is not reachable from main"), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn check_missing_path_is_an_error() {
    let root = temp_dir("missing");
    fs::write(root.join("main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `ok`;\n}\n").unwrap();
    let missing = root.join("nothere.rein");

    let out = rein(&["check", missing.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(&format!("error: no such file or directory: {}", missing.display())), "{stderr}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn check_directory_inside_project_reports_only_its_files() {
    let root = temp_dir("subdir");
    fs::create_dir_all(root.join("ci")).unwrap();
    fs::write(root.join("main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `ok`;\n}\n").unwrap();
    fs::write(root.join("ci/fix.rein"), "/** F. */\nexport default function fix() {\n  return @./gone;\n}\n").unwrap();
    fs::write(root.join("other.rein"), "/** O. */\nexport default function other() {\n  return @./nope;\n}\n").unwrap();

    let out = rein(&["check", root.join("ci").to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ci/fix.rein") && stdout.contains("cannot find function `@./gone`"), "{stdout}");
    assert!(!stdout.contains("other.rein"), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn check_folder_of_installed_programs_checks_each_program() {
    // An installed-programs folder has no main.rein of its own: each program in it is checked, scoped ones too.
    let root = temp_dir("programs");
    fs::create_dir_all(root.join("good")).unwrap();
    fs::write(root.join("good/main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `ok`;\n}\n").unwrap();
    fs::create_dir_all(root.join("@acme/bad")).unwrap();
    fs::write(root.join("@acme/bad/main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return @./gone;\n}\n").unwrap();

    let out = rein(&["check", root.to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("== ") && stdout.contains("/good") && stdout.contains("/@acme/bad"), "{stdout}");
    assert!(stdout.contains("cannot find function `@./gone`"), "{stdout}");
    assert!(!stdout.contains("no main.rein"), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn check_rejects_a_non_rein_file() {
    let root = temp_dir("notrein");
    fs::write(root.join("notes.txt"), "hello").unwrap();

    let out = rein(&["check", root.join("notes.txt").to_str().unwrap()]);
    assert_eq!(code(&out), 1);
    assert!(String::from_utf8_lossy(&out.stderr).contains("error: not a .rein file"));

    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn check_symlinked_file_is_checked_in_the_project_of_the_link() {
    let a = temp_dir("link-a");
    let b = temp_dir("link-b");
    fs::write(a.join("main.rein"), "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `ok`;\n}\n").unwrap();
    fs::write(b.join("real.rein"), "/** Real. */\nexport default function real() {\n  return `x`;\n}\n").unwrap();
    std::os::unix::fs::symlink(b.join("real.rein"), a.join("link.rein")).unwrap();

    let out = rein(&["check", a.join("link.rein").to_str().unwrap()]);
    assert_eq!(code(&out), 0);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("`link` is not reachable from main"), "{stdout}");
    assert!(!stdout.contains("real"), "{stdout}");

    fs::remove_dir_all(&a).unwrap();
    fs::remove_dir_all(&b).unwrap();
}

#[test]
fn set_twice_is_an_error() {
    let out = rein(&["eval", "merge_pr", "--root", "examples/rein/merge-pr", "--set", "docs_only=yes", "--set", "docs_only=no"]);
    assert_eq!(code(&out), 1);
    assert!(String::from_utf8_lossy(&out.stderr).contains("error: input `docs_only` set twice"));
}

#[test]
fn text_output_uses_typescript_types() {
    let out = rein(&["eval", "merge_pr", "--root", "examples/rein/merge-pr"]);
    assert_eq!(code(&out), 2);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().next().unwrap(),
        "need input docs_only: boolean - Does the PR change only documentation files?"
    );

    let out = rein(&["eval", "merge_pr", "--root", "examples/rein/merge-pr", "--set", "docs_only=no"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().next().unwrap(),
        "need input ci: \"green\" | \"red\" | \"pending\" - What is the CI status of the PR?"
    );

    let out = rein(&["eval", "--root", "examples/rein/merge-pr", "--set", "task=merge"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "next: merge_pr\n  Decide whether a pull request can be merged.\n  docs_only: boolean - Does the PR change only documentation files?\n  ci: \"green\" | \"red\" | \"pending\" - What is the CI status of the PR?\n"
    );
}

#[test]
fn step_question_keeps_every_line_of_a_multi_line_field_doc() {
    let root = temp_dir("fielddoc");
    fs::write(
        root.join("main.rein"),
        "interface Input {\n  /** The link. */\n  pr: string;\n  /** Does the pull request wait for another pull request or change that is\n   * not merged yet? */\n  blocked: boolean;\n  /** Which task? */\n  task: \"a\" | \"b\";\n}\n\n/**\n * Demo.\n */\n@timeout(0)\nexport default function main({ pr, blocked, task }: Input) {\n  if (blocked) {\n    return `blocked ${pr}`;\n  }\n  return `ok`;\n}\n",
    )
    .unwrap();

    let out = rein(&["step", "--root", root.to_str().unwrap(), "--input", "pr=x", "--json"]);
    let v = json(&out);
    assert_eq!(v["key"], "main.blocked");
    assert_eq!(
        v["description"],
        "Does the pull request wait for another pull request or change that is not merged yet?"
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn async_answer_doc_over_several_lines_keeps_every_line() {
    let root = temp_dir("answerdoc");
    fs::write(
        root.join("main.rein"),
        "/** Entry. */\n@timeout(0)\nexport default async function main() {\n  /**\n   * Did the runbook steps\n   * clear the alert?\n   */\n  const fixed: boolean = await request(\n    `Run the steps.`,\n  );\n  if (fixed) {\n    return `closed`;\n  }\n  return `paged`;\n}\n",
    )
    .unwrap();

    let out = rein(&["step", "--root", root.to_str().unwrap(), "--json"]);
    let v = json(&out);
    assert_eq!(v["kind"], "request");
    assert_eq!(v["response"]["description"], "Did the runbook steps clear the alert?");

    fs::remove_dir_all(&root).unwrap();
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("rein-cli-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn running_a_template_is_an_error() {
    let out = rein(&["eval", "refund/tell_customer", "--root", "examples/rein/support-ticket"]);
    assert_eq!(code(&out), 1);
    assert!(String::from_utf8_lossy(&out.stderr).contains("templates are called from functions, not run"));
}

#[test]
fn describe_shows_template_params_as_strings() {
    let out = rein(&["describe", "refund/tell_customer", "--root", "examples/rein/support-ticket"]);
    assert_eq!(code(&out), 0);
    let v = json(&out);
    assert_eq!(v["inputs"][0]["type"], "string");
    assert_eq!(v["inputs"][1]["name"], "next_step");
}

#[test]
fn review_code_delegates_by_risk() {
    let out = rein(&["eval", "merge_pr/review_code", "--root", "examples/rein/merge-pr", "--set", "security_sensitive=yes", "--json"]);
    assert_eq!(code(&out), 0);
    let v = json(&out);
    assert_eq!(v["kind"], "text");
    assert!(v["value"].as_str().unwrap().contains("Model: use opus model"), "{v}");

    let out = rein(&["eval", "merge_pr/review_code", "--root", "examples/rein/merge-pr", "--set", "security_sensitive=no", "--json"]);
    assert!(json(&out)["value"].as_str().unwrap().contains("Model: use haiku model"));
}

#[test]
fn faq_asks_the_agent_for_the_answer_then_continues() {
    let out = rein(&["eval", "faq", "--root", "examples/rein/support-ticket", "--set", "article_found=yes", "--json"]);
    assert_eq!(code(&out), 3);
    let v = json(&out);
    assert_eq!(v["kind"], "request");
    assert_eq!(v["response"]["name"], "solved");
    assert_eq!(v["response"]["type"], "boolean");

    let out = rein(&["eval", "faq", "--root", "examples/rein/support-ticket", "--set", "article_found=yes", "--set", "solved=no"]);
    assert_eq!(code(&out), 0);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("next: escalate"));
}

#[test]
fn docs_cli_names_every_subcommand_and_stays_hidden() {
    let help = String::from_utf8_lossy(&rein(&["--help"]).stdout).into_owned();
    assert!(!help.contains("docs-cli"), "docs-cli must stay out of --help");
    let names: Vec<&str> = help
        .lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|n| *n != "help")
        .collect();
    assert!(!names.is_empty(), "no subcommands found in --help");
    let docs = rein(&["docs-cli"]);
    assert_eq!(code(&docs), 0);
    let md = String::from_utf8_lossy(&docs.stdout);
    for name in names {
        assert!(md.contains(&format!("rein {name}")), "docs-cli misses `{name}`");
    }
}

#[test]
fn named_arguments_bind_in_any_order() {
    let root = temp_dir("named");
    fs::write(root.join("main.rein"), "import { greet } from \"./greet\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return greet(name=`world`, greeting=`Hello`);\n}\n").unwrap();
    fs::write(root.join("greet.rein"), GREET).unwrap();

    let out = rein(&["eval", "main", "--root", root.to_str().unwrap()]);
    assert_eq!(code(&out), 0, "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "Hello world");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn call_arguments_must_be_named_and_known() {
    let cases = [
        ("return @./greet(\"world\", \"Hello\");", 1, "missing argument `greeting` in call to `@./greet`; write `greeting=value`"),
        ("return @./greet(greeting=`Hello`, who=`world`);", 1, "`who` is not a parameter of `@./greet`; parameters are greeting, name"),
        ("return @./greet(greeting=`Hi`, greeting=`Hello`, name=`world`);", 1, "`greeting` is given twice in call to `@./greet`; give each name once"),
        ("return @./greet(name=`world`, greeting=`Hello`);", 0, "0 errors"),
    ];
    for (i, (body, want, message)) in cases.into_iter().enumerate() {
        let root = temp_dir(&format!("args{i}"));
        fs::write(root.join("main.rein"), format!("/** Entry. */\n@timeout(0)\nexport default function main() {{\n  {body}\n}}\n")).unwrap();
        fs::write(root.join("greet.rein"), GREET).unwrap();

        let out = rein(&["check", root.to_str().unwrap()]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(code(&out), want, "{body}: {stdout}{stderr}");
        assert!(stdout.contains(message) || stderr.contains(message), "{body}: {stdout}{stderr}");

        fs::remove_dir_all(&root).unwrap();
    }
}

/// A template with two parameters, used by the argument tests above.
const GREET: &str = "interface Input {\n  /** Greeting. */\n  greeting: string;\n  /** Who? */\n  name: string;\n}\n\n/** Greet. */\nexport default function greet({ greeting, name }: Input) {\n  return `${greeting} ${name}`;\n}\n";

#[test]
fn step_with_root_starts_at_the_entry_in_the_manifest() {
    // `check` uses `entry` from rein.json. `step --root` must start there too, not at `main`.
    let root = temp_dir("entry-root");
    fs::write(root.join("rein.json"), r#"{"entry": "start"}"#).unwrap();
    fs::write(root.join("start.rein"), "/** Start. */\n@timeout(0)\nexport default function start() {\n  return `go`;\n}\n").unwrap();
    fs::write(root.join("main.rein"), "/** Main. */\n@timeout(0)\nexport default function main() {\n  return `main`;\n}\n").unwrap();

    let out = rein(&["step", "--root", root.to_str().unwrap(), "--json"]);
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stdout));
    assert_eq!(json(&out)["instruction"], "go");

    fs::remove_dir_all(&root).unwrap();
}

/// A project whose entry calls `@./ci/fix`, a deprecated reference.
fn deprecated_project(tag: &str) -> PathBuf {
    let root = temp_dir(tag);
    fs::create_dir_all(root.join("ci")).unwrap();
    fs::write(root.join("ci/fix.rein"), "/** Fix CI. */\nexport default function fix() {\n  return `Fix the CI.`;\n}\n").unwrap();
    fs::write(root.join("main.rein"), "/** Main. */\n@timeout(0)\nexport default function main() {\n  return @./ci/fix;\n}\n").unwrap();
    root
}

#[test]
fn check_summary_counts_deprecated_references_and_exits_zero() {
    let root = deprecated_project("deprecated-summary");
    let out = rein(&["check", root.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code(&out), 0, "{stderr}");
    assert!(stderr.contains("1 deprecated imports and references; they become errors on 2026-12-19"), "{stderr}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("warning: `@./ci/fix` is deprecated"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn check_deny_deprecated_makes_each_deprecation_an_error() {
    let root = deprecated_project("deprecated-deny");
    let out = rein(&["check", root.to_str().unwrap(), "--deny-deprecated"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(code(&out), 1, "{stdout}");
    assert!(stdout.contains("error: `@./ci/fix` is deprecated"), "{stdout}");
    assert!(!stdout.contains("warning: `@./ci/fix`"), "{stdout}");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn step_on_a_project_with_at_references_shows_no_deprecation() {
    let root = deprecated_project("deprecated-step");
    let out = rein(&["step", "--root", root.to_str().unwrap(), "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(code(&out), 0, "{stdout}");
    assert!(!stdout.contains("deprecated"), "{stdout}");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn describe_without_main_fails_fast() {
    // Describe must not walk a folder that has no main.rein: that walk is what made it hang.
    let dir = std::env::temp_dir().join(format!("rein-describe-no-main-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rein"))
        .args(["describe", "issue-creation", "--root"])
        .arg(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(code(&out), 1);
    assert!(String::from_utf8_lossy(&out.stderr).contains("no main.rein"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(unix)]
#[test]
fn check_reports_an_unreadable_scope_folder() {
    // An unreadable `@scope` folder must fail the check, not pass as if it held no programs.
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("rein-check-unreadable-{}", std::process::id()));
    let scope = dir.join("@locked");
    fs::create_dir_all(&scope).unwrap();
    fs::set_permissions(&scope, fs::Permissions::from_mode(0o000)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rein")).args(["check"]).arg(&dir).output().unwrap();
    fs::set_permissions(&scope, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code(&out), 1, "{stderr}");
    assert!(stderr.contains("cannot read"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn check_reports_an_unreadable_program_folder() {
    // An unreadable program folder must fail the check, even when a sibling program is fine.
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("rein-check-unreadable-child-{}", std::process::id()));
    let (ok, locked) = (dir.join("ok"), dir.join("locked"));
    fs::create_dir_all(&ok).unwrap();
    fs::create_dir_all(&locked).unwrap();
    fs::write(ok.join("main.rein"), "").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rein")).args(["check"]).arg(&dir).output().unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code(&out), 1, "{stderr}");
    assert!(stderr.contains("cannot read"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn check_skips_a_plain_file_in_a_scope_folder() {
    // A file such as .DS_Store in an `@scope` folder is not a program, so it must not fail the check.
    let dir = std::env::temp_dir().join(format!("rein-check-scope-file-{}", std::process::id()));
    let scope = dir.join("@scope");
    fs::create_dir_all(scope.join("ok")).unwrap();
    fs::write(scope.join("ok").join("main.rein"), "").unwrap();
    fs::write(scope.join(".DS_Store"), "").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rein")).args(["check"]).arg(&dir).output().unwrap();
    fs::remove_dir_all(&dir).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("cannot read"), "{stderr}");
}
