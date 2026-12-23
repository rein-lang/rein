//! `?? value` after an `await`: a call or a request that fails or passes its budget gives the fallback as its answer,
//! and the walk goes on after the `await`.

use super::*;
use crate::clock::{enforce, Clock};
use crate::project_fixture::project;

fn req(answers: &[(&str, &str)]) -> StepRequest {
    StepRequest {
        version: PROTOCOL_VERSION,
        entry: "main".into(),
        answers: answers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        flow: None,
        inputs: BTreeMap::new(),
        walk: false,
    }
}

/// `main` awaits `callee` with `?? false`, then says whether the call finished.
fn caller(callee: &str) -> Project {
    caller_with(" ?? false", &[("wait.rein", callee)])
}

/// `main` awaits `wait` with `fallback` after it, in a project with `files`.
fn caller_with(fallback: &str, files: &[(&str, &str)]) -> Project {
    let main = format!("import {{ wait }} from \"./wait\";\n/** Start. */\n@timeout(0)\nexport default async function main() {{\n  /** Did wait finish? */\n  const a: boolean = await wait{fallback};\n  if (a) {{\n    return `done`;\n  }}\n  return `skipped`;\n}}\n");
    let mut all = vec![("main.rein", main.as_str())];
    all.extend_from_slice(files);
    project(&all)
}

/// A callee with a 1s budget that asks one request.
const WAIT: &str = "/** Ask. */\n@timeout(\"1s\")\nexport default async function wait() {\n  /** Ok? */\n  const ok: boolean = await request(`Ask`);\n  if (ok) {\n    return `ok`;\n  }\n  return `no`;\n}\n";

fn done(step: &StepResponse) -> &str {
    match step {
        StepResponse::Done { instruction, .. } => instruction,
        other => panic!("not done: {other:?}"),
    }
}

#[test]
fn a_call_in_time_gives_its_own_answer() {
    let project = caller(WAIT);
    let mut request = req(&[]);
    let first = step(&project, &request);
    assert_eq!(first.asked(), Some("main.a>wait.ok"));
    let mut clock = Clock::start(0, None);
    assert!(enforce(&project, &mut request, &first, &mut clock, "run r", 0).is_none());
    // The callee is answered at 500, inside its budget. Its text asks for `main.a`, which no call budget binds.
    request.answers.insert("main.a>wait.ok".into(), "true".into());
    let result = step(&project, &request);
    assert_eq!(result.asked(), Some("main.a"));
    assert!(enforce(&project, &mut request, &result, &mut clock, "run r", 500).is_none());
    request.answers.insert("main.a".into(), "true".into());
    assert_eq!(done(&step(&project, &request)), "done");
}

#[test]
fn a_call_past_its_budget_gives_the_fallback_and_the_walk_goes_on() {
    let project = caller(WAIT);
    let mut request = req(&[]);
    let first = step(&project, &request);
    let mut clock = Clock::start(0, None);
    assert!(enforce(&project, &mut request, &first, &mut clock, "run r", 0).is_none());
    let next = enforce(&project, &mut request, &first, &mut clock, "run r", 1_000).expect("the fallback answers");
    assert_eq!(done(&next), "skipped");
    assert_eq!(request.answers.get("main.a").map(String::as_str), Some("false"));
    assert!(!next.is_timeout());
}

#[test]
fn the_run_budget_is_not_caught_by_a_fallback() {
    let project = caller(WAIT);
    let mut request = req(&[]);
    let first = step(&project, &request);
    // The run budget is not inside the call, so the fallback does not catch it: nothing extends the run.
    let mut clock = Clock::start(0, Some(500));
    let timeout = enforce(&project, &mut request, &first, &mut clock, "run r", 500).expect("timed out");
    assert!(timeout.is_timeout(), "{timeout:?}");
    assert!(!request.answers.contains_key("main.a"));
}

#[test]
fn a_request_past_its_budget_gives_the_fallback() {
    let main = "/** Ask. */\n@timeout(0)\nexport default async function main() {\n  /** Ready? */\n  const ready: \"yes\" | \"late\" = await request(`Wait for CI`, { timeout: \"1s\" })\n    ?? \"late\";\n  switch (ready) {\n    case \"yes\":\n      return `ok`;\n    case \"late\":\n      return `CI is slow.`;\n  }\n}\n";
    let project = project(&[("main.rein", main)]);
    let mut request = req(&[]);
    let first = step(&project, &request);
    assert_eq!(first.asked(), Some("main.ready"), "{first:?}");
    let mut clock = Clock::start(0, None);
    // The request budget starts when the request is first returned, at 0.
    assert!(enforce(&project, &mut request, &first, &mut clock, "run r", 0).is_none());
    assert!(enforce(&project, &mut request, &first, &mut clock, "run r", 999).is_none());
    let next = enforce(&project, &mut request, &first, &mut clock, "run r", 1_000).expect("the fallback answers");
    assert_eq!(done(&next), "CI is slow.");
}

#[test]
fn a_call_that_fails_gives_the_fallback() {
    // `wait` and `spin` hand off to each other, so the walk fails at the step limit.
    let spin = "import { spin } from \"./spin\";\n/** Spin. */\nexport default function wait() {\n  return spin;\n}\n";
    let back = "import { wait } from \"./wait\";\n/** Back. */\nexport default function spin() {\n  return wait;\n}\n";
    let files = [("wait.rein", spin), ("spin.rein", back)];
    assert_eq!(done(&step(&caller_with(" ?? false", &files), &req(&[]))), "skipped");
    let failed = step(&caller_with("", &files), &req(&[]));
    assert!(matches!(&failed, StepResponse::Error { message, .. } if message.contains("did not finish")), "{failed:?}");
}

#[test]
fn a_struct_fallback_is_a_literal_with_every_field() {
    let main = "interface Pick {\n  /** The PR link. */\n  pr: string;\n  /** Found one? */\n  found: boolean;\n}\n/** Ask. */\n@timeout(0)\nexport default async function main() {\n  /** The pick. */\n  const pick: Pick = await request(`Pick`, { timeout: \"1s\" })\n    ?? { pr: `-`, found: false };\n  if (pick.found) {\n    return `Open ${pick.pr}.`;\n  }\n  return `Nothing to do.`;\n}\n";
    let project = project(&[("main.rein", main)]);
    let mut request = req(&[]);
    let first = step(&project, &request);
    assert_eq!(first.asked(), Some("main.pick"), "{first:?}");
    let mut clock = Clock::start(0, None);
    assert!(enforce(&project, &mut request, &first, &mut clock, "run r", 0).is_none());
    let next = enforce(&project, &mut request, &first, &mut clock, "run r", 1_000).expect("the fallback answers");
    assert_eq!(done(&next), "Nothing to do.");
    assert_eq!(request.answers["main.pick"], r#"{"found":false,"pr":"-"}"#);
}

#[test]
fn a_fallback_outside_the_type_is_a_check_error() {
    let main = "/** Ask. */\n@timeout(0)\nexport default async function main() {\n  /** Ready? */\n  const ready: \"yes\" | \"no\" = await request(`Ask`) ?? \"maybe\";\n  switch (ready) {\n    case \"yes\":\n      return `ok`;\n    case \"no\":\n      return `no`;\n  }\n}\n";
    let StepResponse::Error { diagnostics, .. } = step(&project(&[("main.rein", main)]), &req(&[])) else {
        panic!("not refused")
    };
    assert!(diagnostics.iter().any(|d| d.message.starts_with("the fallback does not fit `ready`")), "{diagnostics:?}");
}
