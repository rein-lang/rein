//! A program hands off to another installed program by name. Programs come from a temp REIN_HOME.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn rein(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(args)
        .env("REIN_HOME", home)
        .env("REIN_SYSTEM_DIRS", home.join("none"))
        .output()
        .unwrap()
}

fn program(home: &Path, name: &str, main: &str) {
    let dir = home.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.rein"), main).unwrap();
    fs::write(dir.join("rein.json"), r#"{"entry":"main.rein"}"#).unwrap();
}

const TARGET: &str = "interface Input {\n  /** The PR link. */\n  pr: string;\n  /** Is it a draft? */\n  draft: boolean;\n}\n/** Handle a PR. */\n@timeout(0)\nexport default function main({ pr, draft }: Input) {\n  if (draft) {\n    return `Skip ${pr}.`;\n  }\n  return `Handle ${pr}.`;\n}\n";

/// The named import of the `pr-handling` program's entry.
const IMPORT_PR: &str = "import { main as prHandling } from \"pr-handling\";\n\n";

fn caller(import: &str, call: &str) -> String {
    format!("{import}/** Handler. */\n@timeout(0)\nexport default function main(\n  /** The PR link. */\n  pr: string,\n) {{\n  return {call};\n}}\n")
}

fn sandbox(tag: &str, import: &str, call: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("rein-handoff-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    program(&home, "pr-handling", TARGET);
    program(&home, "handler", &caller(import, call));
    home
}

#[test]
fn check_step_and_graph_follow_a_program_hand_off() {
    let home = sandbox("ok", IMPORT_PR, "prHandling(pr=pr)");
    let handler = home.join("handler");
    let out = rein(&home, &["check", handler.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let out = rein(&home, &["step", "handler", "--input", "pr=u/1", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("@pr-handling/main.draft"), "{text}");

    let out = rein(&home, &["step", "handler", "--input", "pr=u/1", "--answer", "@pr-handling/main.draft=false", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Handle u/1."), "{text}");

    let out = rein(&home, &["graph", "handler", "--format", "json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("\"kind\": \"program\"") && text.contains("\"handoff\""), "{text}");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn check_rejects_an_unknown_program() {
    let home = sandbox("unknown", "", "@pr-handlng/main(pr=pr)");
    let out = rein(&home, &["check", home.join("handler").to_str().unwrap()]);
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("unknown program `pr-handlng`"), "{text}");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn step_carries_a_struct_answer_field_into_a_program_hand_off() {
    let home = std::env::temp_dir().join(format!("rein-handoff-struct-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    program(&home, "pr-handling", TARGET);
    program(&home, "picker", "import { main as prHandling } from \"pr-handling\";\n\ninterface Pick {\n  /** The link of the pull request. */\n  pr: string;\n  /** Which task runs. */\n  task: \"review\" | \"merge\";\n}\n/** Picks a PR. */\n@timeout(0)\nexport default async function main() {\n  /** The pull request of the next notification. */\n  const pick: Pick = await request(`Pick the next pull request notification.`);\n  return prHandling(pr=pick.pr);\n}\n");
    let out = rein(&home, &["check", home.join("picker").to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));

    let out = rein(&home, &["step", "picker", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("\"type\":\"struct\"") && text.contains("\"fields\"") && text.contains("main.pick"), "{text}");

    let out = rein(&home, &["step", "picker", "--answer", "main.pick={\"pr\":\"\",\"task\":\"merge\"}", "--json"]);
    assert!(!out.status.success());
    let out = rein(&home, &["step", "picker", "--answer", "main.pick={\"pr\":\"https://x/pr/1 (draft)\",\"task\":\"merge\"}", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("@pr-handling/main.draft"), "{text}");

    let out = rein(&home, &["step", "picker", "--answer", "main.pick={\"pr\":\"https://x/pr/1\",\"task\":\"merge\"}", "--answer", "@pr-handling/main.draft=false", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Handle https://x/pr/1."), "{text}");

    // On stdin the answer is a real JSON object.
    let request = r#"{"entry":"main","answers":{"main.pick":{"pr":"https://x/pr/2","task":"review"},"@pr-handling/main.draft":"false"}}"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(["step", "picker", "--stdin"])
        .env("REIN_HOME", &home)
        .env("REIN_SYSTEM_DIRS", home.join("none"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(request.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Handle https://x/pr/2.") && text.contains("\"main.pick\":{\"pr\""), "{text}");
    fs::remove_dir_all(&home).unwrap();
}

/// Installs `a`, which asks one question and hands off to `b`, and `b`, which asks one question and returns
/// `b_call`, and `c`, which is done at once. Returns the REIN_HOME.
fn chain(tag: &str, b_call: &str) -> PathBuf {
    chain_with(tag, "", b_call)
}

/// [`chain`], with `b_imports` (import lines, each ending in a newline) written before the function of `b`.
fn chain_with(tag: &str, b_imports: &str, b_call: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("rein-handoff-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let ask = |name: &str, call: &str| {
        format!("/** {name}. */\n@timeout(0)\nexport default function main(\n  /** Go on? */\n  go: boolean,\n) {{\n  if (go) {{\n    return {call};\n  }}\n  return `stop`;\n}}\n")
    };
    program(&home, "a", &ask("A", "@b/main"));
    program(&home, "b", &format!("{b_imports}{}", ask("B", b_call)));
    program(&home, "c", "/** C. */\n@timeout(0)\nexport default function main() {\n  return `done c`;\n}\n");
    home
}

/// The first step of `a` is an error that names `missing`, and `rein check` and `rein run` report the same.
fn assert_first_step_names(home: &Path, missing: &str) {
    let out = rein(home, &["step", "a", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("\"kind\":\"error\"") && text.contains(missing), "{text}");
    let out = rein(home, &["check", home.join("a").to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains(missing), "{out:?}");
    let out = rein(home, &["run", "a"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains(missing), "{out:?}");
}

#[test]
fn a_chain_of_hand_offs_with_every_program_installed_runs() {
    let home = chain("present", "@c/main");
    let out = rein(&home, &["check", home.join("a").to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let out = rein(&home, &["step", "a", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let out = rein(&home, &["step", "a", "--answer", "main.go=true", "--answer", "@b/main.go=true", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("done c") && text.contains("@c/main"), "{text}");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn first_step_names_a_program_missing_behind_another_program() {
    let home = chain("transitive", "@d/main");
    assert_first_step_names(&home, "`@b/main` hands off to `@d/main`: unknown program `d`; run `rein list` to list programs, or `rein install -g d` to install it");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn first_step_names_a_hand_off_inside_an_installed_program() {
    let home = chain("nofn", "@c/other");
    assert_first_step_names(&home, "`@b/main` hands off to `@c/other`: `@c/other` reaches inside program `c`; import its entry from `c` instead. If `other` must run alone, move it to its own program: https://rein-lang.com/docs/call-programs-by-entry");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn first_step_names_a_program_missing_from_the_entry() {
    let home = chain("direct", "@c/main");
    fs::remove_dir_all(home.join("b")).unwrap();
    assert_first_step_names(&home, "unknown program `b`; run `rein list` to list programs, or `rein install -g b` to install it");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_chain_of_named_imports_with_every_program_installed_runs() {
    let home = chain_with("imports-present", "import { main as c } from \"c\";\n\n", "c");
    let out = rein(&home, &["check", home.join("a").to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let out = rein(&home, &["step", "a", "--answer", "main.go=true", "--answer", "@b/main.go=true", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("done c") && text.contains("@c/main"), "{text}");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn first_step_names_a_named_import_of_a_program_missing_behind_another_program() {
    let home = chain_with("imports-missing", "import { main as d } from \"d\";\n\n", "d");
    assert_first_step_names(&home, "`@b/main` hands off to `@d`: unknown program `d`; run `rein list` to list programs, or `rein install -g d` to install it");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn first_step_names_a_named_import_of_a_function_the_program_does_not_declare() {
    let home = chain_with("imports-nofn", "import { other as c } from \"c\";\n\n", "c");
    assert_first_step_names(&home, "`@b/main` hands off to `@c`: `c` declares `main`, not `other`; write `import { main } from ");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_package_reaches_only_the_programs_its_package_json_declares() {
    let home = sandbox("deps", IMPORT_PR, "prHandling(pr=pr)");
    let handler = home.join("handler");
    fs::write(handler.join("package.json"), r#"{"name": "handler"}"#).unwrap();
    let out = rein(&home, &["check", handler.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("program `pr-handling` is not a dependency of `handler`"), "{text}");

    let out = rein(&home, &["step", "handler", "--input", "pr=u/1", "--json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("is not a dependency of `handler`"), "{text}");

    fs::write(handler.join("package.json"), r#"{"name": "handler", "dependencies": {"pr-handling": "1"}}"#).unwrap();
    let out = rein(&home, &["check", handler.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}

const AWAITER: &str = "import { main as prHandling } from \"pr-handling\";\n\n/** Handler. */\n@timeout(0)\nexport default async function main(\n  /** The PR link. */\n  pr: string,\n) {\n  /** Was the PR handled? */\n  const handled: boolean = await prHandling(pr=pr);\n\n  if (handled) {\n    return `Report ${pr} as handled.`;\n  }\n\n  return `Report ${pr} as open.`;\n}\n";

#[test]
fn await_of_a_program_follows_the_dependency_rule_and_returns_its_result() {
    let home = std::env::temp_dir().join(format!("rein-handoff-await-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    program(&home, "pr-handling", TARGET);
    program(&home, "handler", AWAITER);
    let handler = home.join("handler");
    fs::write(handler.join("package.json"), r#"{"name": "handler"}"#).unwrap();
    let out = rein(&home, &["check", handler.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("program `pr-handling` is not a dependency of `handler`"), "{text}");

    fs::write(handler.join("package.json"), r#"{"name": "handler", "peerDependencies": {"pr-handling": "*"}}"#).unwrap();
    let out = rein(&home, &["check", handler.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));

    let draft = "main.handled>@pr-handling/main.draft=false";
    let out = rein(&home, &["step", "handler", "--input", "pr=u/1", "--answer", draft, "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((v["kind"].as_str(), v["key"].as_str()), (Some("request"), Some("main.handled")), "{v}");
    assert_eq!(v["instruction"], "Handle u/1.\n\nThen answer `main.handled` with the result.");

    let out = rein(&home, &["step", "handler", "--input", "pr=u/1", "--answer", draft, "--answer", "main.handled=yes", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((v["kind"].as_str(), v["instruction"].as_str()), (Some("done"), Some("Report u/1 as handled.")), "{v}");

    let out = rein(&home, &["graph", "handler", "--format", "json"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("\"call\"") && text.contains("\"kind\": \"program\""), "{text}");
    fs::remove_dir_all(&home).unwrap();
}
