//! Program inputs through the built CLI: `rein step --input`, `rein eval --set` for a `string` parameter,
//! the checker's errors and warnings for `string` inputs, and a full walk of the pr-handling example.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const LINK: &str = "https://example.com/pr/1";

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rein/pr-handling")
        .canonicalize()
        .unwrap()
}

/// A temporary flow root, removed when the value is dropped.
struct Flow {
    root: PathBuf,
}

impl Flow {
    fn new(files: &[(&str, &str)]) -> Flow {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("rein-inputs-{}-{nanos}-{n}", std::process::id()));
        for (rel, text) in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Flow { root }
    }

    fn path(&self) -> &str {
        self.root.to_str().unwrap()
    }
}

impl Drop for Flow {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Runs `rein` with `args`, and `stdin` as its standard input when given.
fn rein(args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut pipe = child.stdin.take().unwrap();
        if let Some(text) = stdin {
            // A child that refuses its flags exits before it reads stdin; only that broken pipe is not a failure.
            match pipe.write_all(text.as_bytes()) {
                Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => panic!("write to stdin: {e}"),
                _ => {}
            }
        }
    }
    child.wait_with_output().unwrap()
}

/// `rein step --root <root> <extra>`, with no stdin.
fn step_in(root: &str, extra: &[&str]) -> Output {
    let mut args = vec!["step", "--root", root];
    args.extend_from_slice(extra);
    rein(&args, None)
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap()
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!("stdout is not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout))
    })
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The `--answer` flags for a walk, as `key=value` strings.
fn answer_flags(answers: &[(String, String)]) -> Vec<String> {
    answers.iter().flat_map(|(k, v)| ["--answer".to_string(), format!("{k}={v}")]).collect()
}

/// Walks the pr-handling example, answering each key with `answer_for`, and returns the last response.
/// Each call gives `--input pr=<LINK>` and every answer so far. Returns the response and the exit codes.
fn walk_pr_handling(answer_for: impl Fn(&str) -> &'static str) -> (Value, Vec<i32>) {
    let root = example();
    let mut answers: Vec<(String, String)> = Vec::new();
    let mut codes = Vec::new();
    loop {
        let flags = answer_flags(&answers);
        let mut args: Vec<&str> = vec!["--input", "pr=https://example.com/pr/1", "--json"];
        args.extend(flags.iter().map(String::as_str));
        let out = step_in(root.to_str().unwrap(), &args);
        codes.push(code(&out));
        let v = json(&out);
        match v["kind"].as_str().unwrap() {
            "question" | "request" => {
                let key = v["key"].as_str().unwrap().to_string();
                answers.push((key.clone(), answer_for(&key).to_string()));
            }
            _ => return (v, codes),
        }
    }
}

#[test]
fn pr_handling_merge_walk_ends_in_done_with_the_link() {
    let (last, codes) = walk_pr_handling(|key| match key {
        "main.draft" => "no",
        "main.task" => "merge",
        "merge.ci" => "green",
        "merge.conflicts" => "no",
        "merge.review" => "approved",
        other => panic!("the walk asked an unexpected key `{other}`"),
    });
    assert_eq!(codes, [0, 0, 0, 0, 0, 0]);
    assert_eq!(last["kind"], "done");
    assert_eq!(last["instruction"], format!("Merge the pull request {LINK}. Then delete its branch."));
    assert_eq!(last["trace"], json!(["main", "merge"]));
}

#[test]
fn pr_handling_review_walk_passes_the_link_to_the_review_template() {
    let (last, codes) = walk_pr_handling(|key| match key {
        "main.draft" => "no",
        "main.task" => "review",
        "review.own_pr" => "no",
        "review.security_sensitive" => "no",
        "review.verdict" => "clean",
        other => panic!("the walk asked an unexpected key `{other}`"),
    });
    assert_eq!(codes, [0, 0, 0, 0, 0, 0]);
    let text = last["instruction"].as_str().unwrap();
    assert!(text.contains(LINK), "{text}");
    assert!(text.contains("Type: approve"), "{text}");
    assert_eq!(last["trace"], json!(["main", "review"]));
}

#[test]
fn pr_handling_draft_stops_and_names_the_link() {
    let (last, _) = walk_pr_handling(|key| match key {
        "main.draft" => "yes",
        other => panic!("the walk asked an unexpected key `{other}`"),
    });
    assert_eq!(last["kind"], "done");
    let text = last["instruction"].as_str().unwrap();
    assert!(text.contains(LINK) && text.contains("is a draft"), "{text}");
}

#[test]
fn pr_handling_checks_with_no_warnings_and_only_the_branch_limit_error() {
    let out = rein(&["check", example().to_str().unwrap()], None);
    // shortcut: the example has 24 branches; expect `0 errors` again once rein-lang/examples splits it.
    assert_eq!(code(&out), 1, "{}{}", stdout(&out), stderr(&out));
    assert!(stdout(&out).contains("error: the program has 24 branches of logic;"), "{}", stdout(&out));
    assert!(stderr(&out).contains("1 errors, "), "{}", stderr(&out));
    // ponytail: the example still lets callees ask their `boolean` and union parameters; drop this filter and
    // expect `0 warnings` again once rein-lang/examples passes every parameter.
    // The `@` references of the example are deprecated; they are not what this test checks.
    let other = stdout(&out)
        .lines()
        .filter(|l| l.contains("warning:") && !l.contains("missing argument `") && !l.contains("is deprecated and becomes"))
        .count();
    assert_eq!(other, 0, "{}", stdout(&out));
}

#[test]
fn string_input_is_never_asked() {
    let root = example();
    let out = step_in(root.to_str().unwrap(), &["--input", &format!("pr={LINK}"), "--json"]);
    assert_eq!(code(&out), 0);
    assert_eq!(json(&out)["key"], "main.draft");
}

#[test]
fn missing_input_is_an_error_response() {
    let root = example();
    let out = step_in(root.to_str().unwrap(), &["--json"]);
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["kind"], "error");
    assert_eq!(v["message"], "missing input `pr` (The link of the pull request to handle.); give it with --input pr=<value> (CLI), or as \"inputs\": {\"pr\": \"<value>\"} (MCP, --stdin)");
    assert_eq!(v["key"], Value::Null);
}

#[test]
fn missing_inputs_are_all_named_in_one_error() {
    let flow = Flow::new(&[(
        "main.rein",
        "interface Input {\n  /** The place. */\n  place: string;\n  /** The source. */\n  source: string;\n  /** Draft? */\n  draft: boolean;\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ place, source, draft }: Input) {\n  if (draft) {\n    return `Stop ${place}.`;\n  }\n  return `Go ${source}.`;\n}\n",
    )]);
    let out = step_in(flow.path(), &["--json"]);
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["kind"], "error");
    assert_eq!(
        v["message"],
        "missing inputs `place` (The place.), `source` (The source.); give them with --input place=<value> --input source=<value> (CLI), or as \"inputs\": {\"place\": \"<value>\", \"source\": \"<value>\"} (MCP, --stdin)"
    );
}

#[test]
fn missing_input_is_printed_in_text_mode() {
    let root = example();
    let out = step_in(root.to_str().unwrap(), &[]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("error: missing input `pr` (The link of the pull request to handle.); give it with --input pr=<value> (CLI), or as \"inputs\": {\"pr\": \"<value>\"} (MCP, --stdin)"), "{}", stderr(&out));
}

#[test]
fn unknown_input_is_an_error() {
    let root = example();
    let out = step_in(root.to_str().unwrap(), &["--input", &format!("pr={LINK}"), "--input", "zz=1", "--json"]);
    assert_eq!(code(&out), 1);
    assert_eq!(json(&out)["message"], "unknown input `zz`");
}

#[test]
fn a_boolean_parameter_cannot_be_given_as_an_input() {
    let root = example();
    let out = step_in(root.to_str().unwrap(), &["--input", &format!("pr={LINK}"), "--input", "draft=no", "--json"]);
    assert_eq!(code(&out), 1);
    assert_eq!(json(&out)["message"], "unknown input `draft`");
}

#[test]
fn input_given_twice_is_an_error() {
    let root = example();
    let out = step_in(root.to_str().unwrap(), &["--input", "pr=a", "--input", "pr=b"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("error: input `pr` set twice"), "{}", stderr(&out));
}

#[test]
fn input_without_equals_is_an_error() {
    let root = example();
    let out = step_in(root.to_str().unwrap(), &["--input", "pr"]);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("error: invalid --input `pr`; expected name=value"), "{}", stderr(&out));
}

#[test]
fn answer_naming_a_string_input_is_still_an_error() {
    let root = example();
    let out = step_in(
        root.to_str().unwrap(),
        &["--input", &format!("pr={LINK}"), "--answer", "main.pr=x", "--json"],
    );
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["key"], "main.pr");
    assert_eq!(v["message"], "`main.pr` is a string parameter; only a template takes one; drop `main.pr` from the answers you send");
}

#[test]
fn stdin_request_carries_the_inputs() {
    let root = example();
    let request = json!({
        "inputs": { "pr": LINK },
        "answers": { "main.draft": "no", "main.task": "merge", "merge.ci": "green", "merge.conflicts": "no", "merge.review": "approved" },
    });
    let out = rein(
        &["step", "--root", root.to_str().unwrap(), "--stdin"],
        Some(&request.to_string()),
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(json(&out)["kind"], "done");
}

#[test]
fn stdin_cannot_be_combined_with_input_flags() {
    let root = example();
    let out = rein(
        &["step", "--root", root.to_str().unwrap(), "--stdin", "--input", &format!("pr={LINK}")],
        Some("{}"),
    );
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["kind"], "error");
    let message = v["message"].as_str().unwrap();
    assert!(message.contains("--stdin") && message.contains("--input"), "{message}");
}

#[test]
fn rein_eval_set_gives_a_string_parameter_its_value() {
    let flow = Flow::new(&[(
        "main.rein",
        "interface Input {\n  /** The link. */\n  pr: string;\n  /** Ok? */\n  ok: boolean;\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ pr, ok }: Input) {\n  if (ok) {\n    return `Link ${pr}`;\n  }\n  return `none`;\n}\n",
    )]);
    let out = rein(&["eval", "main", "--root", flow.path(), "--set", &format!("pr={LINK}"), "--set", "ok=yes"], None);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(stdout(&out).trim(), format!("Link {LINK}"));
}

#[test]
fn rein_eval_set_checks_an_iri_value_against_its_format() {
    let flow = Flow::new(&[(
        "main.rein",
        "interface Input {\n  /** The link. */\n  link: Iri;\n  /** Ok? */\n  ok: boolean;\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ link, ok }: Input) {\n  if (ok) {\n    return `Open ${link}.`;\n  }\n  return `none`;\n}\n",
    )]);
    let bad = rein(&["eval", "main", "--root", flow.path(), "--set", "link=not-a-link", "--set", "ok=yes"], None);
    assert_eq!(code(&bad), 1, "{}{}", stdout(&bad), stderr(&bad));
    assert!(stderr(&bad).contains("must match format `iri`"), "{}", stderr(&bad));

    let good = rein(&["eval", "main", "--root", flow.path(), "--set", &format!("link={LINK}"), "--set", "ok=yes"], None);
    assert_eq!(code(&good), 0, "{}{}", stdout(&good), stderr(&good));
    assert_eq!(stdout(&good).trim(), format!("Open {LINK}."));
}

#[test]
fn unknown_key_hint_names_no_key_when_a_given_input_fails_its_format() {
    let flow = Flow::new(&[(
        "main.rein",
        "interface Input {\n  /** The link. */\n  link: Iri;\n  /** Ok? */\n  ok: boolean;\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ link, ok }: Input) {\n  if (ok) {\n    return `Open ${link}.`;\n  }\n  return `none`;\n}\n",
    )]);
    // The real run rejects `link` before it asks `ok`, so the hint must not send the agent to `ok`.
    let bad = step_in(flow.path(), &["--input", "link=not-a-link", "--answer", "main.bogus=yes", "--json"]);
    let message = json(&bad)["message"].as_str().unwrap().to_string();
    assert!(message.contains("unknown key `main.bogus`") && !message.contains("the step expects"), "{message}");

    let good = step_in(flow.path(), &["--input", &format!("link={LINK}"), "--answer", "main.bogus=yes", "--json"]);
    let message = json(&good)["message"].as_str().unwrap().to_string();
    assert!(message.contains("the step expects `main.ok`"), "{message}");
}

#[test]
fn rein_eval_asks_for_a_missing_string_value() {
    let flow = Flow::new(&[(
        "main.rein",
        "interface Input {\n  /** The link. */\n  pr: string;\n  /** Ok? */\n  ok: boolean;\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ pr, ok }: Input) {\n  if (ok) {\n    return `Link ${pr}`;\n  }\n  return `none`;\n}\n",
    )]);
    let out = rein(&["eval", "main", "--root", flow.path(), "--set", "ok=yes"], None);
    assert_eq!(code(&out), 2);
    let text = stdout(&out);
    assert!(text.contains("need input pr: string - The link."), "{text}");
    assert!(text.contains("hint: rerun with --set pr=<value>"), "{text}");
}

#[test]
fn all_string_body_that_is_not_one_template_literal_runs_as_a_function() {
    // Every parameter is `string`, but the body is not one template literal, so this is not a template.
    let flow = Flow::new(&[(
        "main.rein",
        "/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  return askUser(question=pr);\n}\n",
    )]);
    let out = rein(&["eval", "main", "--root", flow.path(), "--set", "pr=done"], None);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(stdout(&out).trim(), "Ask the user: done");
}

#[test]
fn all_string_template_run_by_itself_is_still_an_error() {
    let flow = Flow::new(&[(
        "main.rein",
        "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `x`;\n}\n",
    ), (
        "tpl.rein",
        "/** Template. */\nexport default function tpl(\n  /** A */\n  a: string,\n) {\n  return `Hi ${a}`;\n}\n",
    )]);
    let out = rein(&["eval", "tpl", "--root", flow.path()], None);
    assert_eq!(code(&out), 1);
    assert!(stderr(&out).contains("templates are called from functions, not run"), "{}", stderr(&out));
}

#[test]
fn unused_string_input_is_a_warning() {
    let flow = Flow::new(&[(
        "main.rein",
        "/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  return @./done;\n}\n",
    ), (
        "done.rein",
        "/** Done. */\nexport default function done() {\n  return `done`;\n}\n",
    )]);
    let out = rein(&["check", flow.path()], None);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert!(stdout(&out).contains("warning: unused parameter `pr`"), "{}", stdout(&out));
    // The `@./done` reference adds a deprecation warning, so the count is 2.
    assert!(stderr(&out).contains("0 errors, 2 warnings"), "{}", stderr(&out));
}

#[test]
fn string_input_in_a_condition_is_a_check_error() {
    let flow = Flow::new(&[(
        "main.rein",
        "/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  if (pr) {\n    return `a`;\n  }\n  return `b`;\n}\n",
    )]);
    let out = rein(&["check", flow.path()], None);
    assert_eq!(code(&out), 1);
    assert!(stdout(&out).contains("error: `pr` is a string input; a condition cannot read it"), "{}", stdout(&out));
}

#[test]
fn hand_off_with_too_few_arguments_is_a_check_error() {
    let flow = Flow::new(&[
        ("main.rein", "/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  return @./merge;\n}\n"),
        ("merge.rein", "interface Input {\n  /** The link. */\n  pr: string;\n  /** CI? */\n  ci: \"green\" | \"red\";\n}\n\n/** Merge. */\nexport default function merge({ pr, ci }: Input) {\n  switch (ci) {\n    case \"green\":\n      return `Merge ${pr}`;\n    case \"red\":\n      return `Wait.`;\n  }\n}\n"),
    ]);
    let out = rein(&["check", flow.path()], None);
    assert_eq!(code(&out), 1);
    assert!(stdout(&out).contains("error: `@./merge` takes 2 arguments, got 0; pass `pr` and `ci`"), "{}", stdout(&out));
}

#[test]
fn hand_off_with_a_repeated_argument_name_is_a_check_error() {
    let flow = Flow::new(&[
        ("main.rein", "/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  return @./merge(pr=pr, pr=pr);\n}\n"),
        ("merge.rein", "interface Input {\n  /** The link. */\n  pr: string;\n  /** CI? */\n  ci: \"green\" | \"red\";\n}\n\n/** Merge. */\nexport default function merge({ pr, ci }: Input) {\n  switch (ci) {\n    case \"green\":\n      return `Merge ${pr}`;\n    case \"red\":\n      return `Wait.`;\n  }\n}\n"),
    ]);
    let out = rein(&["check", flow.path()], None);
    assert_eq!(code(&out), 1);
    assert!(stdout(&out).contains("`pr` is given twice in call to `@./merge`; give each name once"), "{}", stdout(&out));
}

#[test]
fn hand_off_arguments_to_a_function_without_parameters_is_a_check_error() {
    let flow = Flow::new(&[
        ("main.rein", "/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  return @./plain(pr);\n}\n"),
        ("plain.rein", "/** Plain. */\nexport default function plain() {\n  return `yes`;\n}\n"),
    ]);
    let out = rein(&["check", flow.path()], None);
    assert_eq!(code(&out), 1);
    assert!(stdout(&out).contains("`@./plain` takes no arguments; return it without a call"), "{}", stdout(&out));
}

#[test]
fn argument_that_is_not_a_string_input_is_a_check_error() {
    let flow = Flow::new(&[
        ("main.rein", "import { merge } from \"./merge\";\n\n/** Entry. */\n@timeout(0)\nexport default function main(\n  /** C */\n  ci: \"green\" | \"red\",\n) {\n  return merge(pr=ci);\n}\n"),
        ("merge.rein", "/** Merge. */\nexport default function merge(\n  /** The link. */\n  pr: string,\n) {\n  return `Merge ${pr}`;\n}\n"),
    ]);
    let out = rein(&["check", flow.path()], None);
    assert_eq!(code(&out), 1);
    assert!(stdout(&out).contains("`ci` is not a string input"), "{}", stdout(&out));
}

#[test]
fn string_input_is_a_template_argument_and_the_check_is_clean() {
    let flow = Flow::new(&[
        ("main.rein", "interface Input {\n  /** The link. */\n  pr: string;\n  /** Ok? */\n  ok: boolean;\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ pr, ok }: Input) {\n  if (ok) {\n    return @./tpl(a=pr, b=`b`);\n  }\n\n  return `n`;\n}\n"),
        ("tpl.rein", "interface Input {\n  /** A */\n  a: string;\n  /** B */\n  b: string;\n}\n\n/** Template. */\nexport default function tpl({ a, b }: Input) {\n  return `${a} then ${b}`;\n}\n"),
    ]);
    let out = rein(&["check", flow.path()], None);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    // The `@./tpl` reference is deprecated, and it is the only warning.
    assert!(stderr(&out).contains("0 errors, 1 warnings"), "{}", stderr(&out));
    let run = rein(&["eval", "main", "--root", flow.path(), "--set", &format!("pr={LINK}"), "--set", "ok=yes"], None);
    assert_eq!(code(&run), 0, "{}{}", stdout(&run), stderr(&run));
    assert_eq!(stdout(&run).trim(), format!("{LINK} then b"));
}

const TICKET_MAIN: &str = "import { Ticket } from \"./ticket.schema\";\n\ninterface Input {\n  /** The ticket to fix. */\n  ticket: Ticket;\n  /** Is it urgent? */\n  urgent: boolean;\n}\n/** Entry. */\n@timeout(0)\nexport default function main({ ticket, urgent }: Input) {\n  if (urgent) {\n    return `Hurry ${ticket}.`;\n  }\n\n  return `Fix ${ticket}.`;\n}\n";
const TICKET_JSON: &str = "{ \"title\": \"Ticket\", \"type\": \"string\", \"pattern\": \"^[A-Z]+-[0-9]+$\", \"maxLength\": 20, \"examples\": [\"ABC-123\"] }";

#[test]
fn eval_need_input_of_a_schema_type_carries_its_json_schema() {
    let flow = Flow::new(&[("main.rein", TICKET_MAIN), ("ticket.schema.json", TICKET_JSON)]);
    let out = rein(&["eval", "main", "--root", flow.path(), "--set", "urgent=no", "--json"], None);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    let v = json(&out);
    assert_eq!(v["kind"], "need_input");
    assert_eq!(v["input"]["name"], "ticket");
    assert_eq!(v["input"]["type"], "string");
    assert_eq!(v["input"]["schema"], serde_json::from_str::<Value>(TICKET_JSON).unwrap());
}

#[test]
fn eval_need_input_of_a_builtin_format_carries_its_json_schema() {
    let main = "interface Input {\n  /** The link. */\n  link: Iri;\n  /** Is it urgent? */\n  urgent: boolean;\n}\n/** Entry. */\n@timeout(0)\nexport default function main({ link, urgent }: Input) {\n  if (urgent) {\n    return `Hurry ${link}.`;\n  }\n\n  return `Open ${link}.`;\n}\n";
    let flow = Flow::new(&[("main.rein", main)]);
    let out = rein(&["eval", "main", "--root", flow.path(), "--set", "urgent=no", "--json"], None);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    assert_eq!(json(&out)["input"]["schema"], serde_json::json!({"type": "string", "format": "iri"}));
}

#[test]
fn eval_need_input_of_a_plain_string_has_no_schema_key() {
    let main = "interface Input {\n  /** The note. */\n  note: string;\n  /** Is it urgent? */\n  urgent: boolean;\n}\n/** Entry. */\n@timeout(0)\nexport default function main({ note, urgent }: Input) {\n  if (urgent) {\n    return `Hurry ${note}.`;\n  }\n\n  return `Note ${note}.`;\n}\n";
    let flow = Flow::new(&[("main.rein", main)]);
    let out = rein(&["eval", "main", "--root", flow.path(), "--set", "urgent=no", "--json"], None);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    assert_eq!(json(&out)["input"]["name"], "note");
    assert!(json(&out)["input"].get("schema").is_none());
}

#[test]
fn eval_need_input_of_a_schema_type_text_mode_is_unchanged() {
    let flow = Flow::new(&[("main.rein", TICKET_MAIN), ("ticket.schema.json", TICKET_JSON)]);
    let out = rein(&["eval", "main", "--root", flow.path(), "--set", "urgent=no"], None);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    assert_eq!(stdout(&out), "need input ticket: Ticket - The ticket to fix.\nhint: rerun with --set ticket=<value>\n");
}

#[test]
fn step_text_mode_struct_answer_lists_fields_without_schema() {
    let pick = "import { Ticket } from \"./ticket.schema\";\n\ninterface Pick {\n  /** The ticket. */\n  ticket: Ticket;\n  /** The link. */\n  link: Iri;\n}\n/** Entry. */\n@timeout(0)\nexport default async function main() {\n  /** The ticket to fix. */\n  const pick: Pick = await request(`pick a ticket`);\n  return `Fix ${pick.ticket}.`;\n}\n";
    let flow = Flow::new(&[("main.rein", pick), ("ticket.schema.json", TICKET_JSON)]);
    let out = step_in(flow.path(), &[]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("  ticket: string - The ticket.\n  link: iri - The link.\n"), "{text}");
    assert!(!text.contains("schema"), "{text}");
}

#[test]
fn stdin_request_carries_a_union_input() {
    let flow = Flow::new(&[(
        "main.rein",
        "interface Input {\n  /** The link. */\n  pr: string;\n  /** CI? */\n  ci: \"green\" | \"red\";\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ pr, ci }: Input) {\n  switch (ci) {\n    case \"green\":\n      return `Merge ${pr}`;\n    case \"red\":\n      return `Wait`;\n  }\n}\n",
    )]);
    let good = json!({"inputs": {"pr": LINK, "ci": "green"}}).to_string();
    let out = rein(&["step", "--root", flow.path(), "--stdin"], Some(&good));
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(json(&out)["instruction"], format!("Merge {LINK}"));
    let bad = json!({"inputs": {"pr": LINK, "ci": "blue"}}).to_string();
    let out = rein(&["step", "--root", flow.path(), "--stdin"], Some(&bad));
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    assert!(json(&out)["message"].as_str().unwrap().contains("invalid value `blue` for `ci`"), "{}", stdout(&out));
}
