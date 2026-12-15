use super::*;
use crate::project::Project;
use crate::step::{step, StepRequest};
use std::path::PathBuf;

/// A program whose `main` has `main_budget`, and which waits on a request with a 3s budget.
fn waiting(main_budget: &str) -> Project {
    let src = format!(
        "/** Ask. */\n@timeout({main_budget})\nexport default async function main() {{\n  /** Ready? */\n  const ready: boolean = await request(`Wait for CI`, {{ timeout: \"3s\" }});\n  if (ready) {{\n    return `ok`;\n  }}\n  return `no`;\n}}\n"
    );
    Project::from_sources(PathBuf::from("/p"), vec![(PathBuf::from("/p/main.rein"), src)])
}

fn step_of(project: &Project, answers: &Answers) -> StepResponse {
    let req = StepRequest {
        version: PROTOCOL_VERSION,
        entry: "main".into(),
        answers: answers.clone(),
        flow: None,
        inputs: Default::default(),
        walk: false,
    };
    step(project, &req)
}

#[test]
fn run_budget_passes_at_its_deadline() {
    let project = waiting("\"1s\"");
    let answers = Answers::new();
    let first = step_of(&project, &answers);
    let mut clock = Clock::start(1_000, Some(1_000));
    // The run deadline is 2000, and the function deadline is the same. Before it, the wait is fine.
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r1", 1_999).is_none());
    let timeout = enforce(&project, "main", &answers, &first, &mut clock, "run r1", 2_000).expect("timed out");
    let StepResponse::Error { message, reason, budget, key, limit_s, elapsed_s, .. } = timeout else {
        panic!("not an error")
    };
    assert_eq!(reason.as_deref(), Some("timeout"));
    assert_eq!(budget.as_deref(), Some("run"));
    assert_eq!(key.as_deref(), Some("main.ready"));
    assert_eq!((limit_s, elapsed_s), (Some(1), Some(1)));
    assert!(message.starts_with("run r1 passed its 1s limit"), "{message}");
}

#[test]
fn request_budget_starts_when_the_request_is_first_returned() {
    let project = waiting("0");
    let answers = Answers::new();
    let first = step_of(&project, &answers);
    let mut clock = Clock::start(0, None);
    // The request is first returned at 5000, so its 3s budget ends at 8000, not at 3000.
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r", 5_000).is_none());
    assert_eq!(clock.starts.get("req:main.ready"), Some(&5_000));
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r", 7_999).is_none());
    let timeout = enforce(&project, "main", &answers, &first, &mut clock, "run r", 8_000).expect("timed out");
    let StepResponse::Error { budget, limit_s, .. } = timeout else { panic!("not an error") };
    assert_eq!((budget.as_deref(), limit_s), (Some("request main.ready"), Some(3)));
}

#[test]
fn function_budget_starts_at_the_first_step_that_enters_it() {
    let project = waiting("\"2s\"");
    let answers = Answers::new();
    let first = step_of(&project, &answers);
    // No run limit: only the function budget of `main` binds. It starts at 10000, so it ends at 12000.
    let mut clock = Clock::start(0, None);
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r", 10_000).is_none());
    assert_eq!(clock.starts.get("fn:main"), Some(&10_000));
    let timeout = enforce(&project, "main", &answers, &first, &mut clock, "run r", 12_000).expect("timed out");
    let StepResponse::Error { budget, .. } = timeout else { panic!("not an error") };
    assert_eq!(budget.as_deref(), Some("function main"));
}

#[test]
fn an_earlier_run_deadline_still_fires_inside_a_longer_request_budget() {
    // The request allows 3s, but the run allows 1s from its start at 0: the run's deadline fires first.
    let project = waiting("0");
    let answers = Answers::new();
    let first = step_of(&project, &answers);
    let mut clock = Clock::start(0, Some(1_000));
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r", 500).is_none());
    let timeout = enforce(&project, "main", &answers, &first, &mut clock, "run r", 1_000).expect("timed out");
    let StepResponse::Error { budget, .. } = timeout else { panic!("not an error") };
    assert_eq!(budget.as_deref(), Some("run"));
}

#[test]
fn the_earliest_deadline_is_the_one_that_fires() {
    // The function budget is 1s but the run allows 10s: the function fires first, and the run's limit is not named.
    let project = waiting("\"1s\"");
    let answers = Answers::new();
    let first = step_of(&project, &answers);
    let mut clock = Clock::start(0, Some(10_000));
    // The function starts at 0 (its first step), so its deadline is 1000. The run's is 10000.
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r", 0).is_none());
    let timeout = enforce(&project, "main", &answers, &first, &mut clock, "run r", 1_000).expect("timed out");
    let StepResponse::Error { budget, .. } = timeout else { panic!("not an error") };
    assert_eq!(budget.as_deref(), Some("function main"));
}

#[test]
fn zero_is_no_limit_and_a_run_without_a_start_never_times_out() {
    let project = waiting("0");
    let answers = Answers::new();
    let first = step_of(&project, &answers);
    // `@timeout(0)` and no run limit: nothing binds, however late the check is.
    let mut open = Clock::start(0, None);
    assert!(enforce(&project, "main", &answers, &first, &mut open, "run r", u64::MAX / 2).is_none());
    // A run saved before clocks has no start, so no budget binds at all.
    let mut old = Clock { started_at: None, limit_ms: Some(1), starts: BTreeMap::new() };
    assert!(enforce(&project, "main", &answers, &first, &mut old, "run r", 10_000).is_none());
}

#[test]
fn a_step_that_is_not_waiting_is_not_checked() {
    let project = waiting("\"1s\"");
    let mut clock = Clock::start(0, Some(1));
    let done = StepResponse::Done { version: PROTOCOL_VERSION, instruction: String::new(), answers: Answers::new(), trace: Vec::new() };
    assert!(enforce(&project, "main", &Answers::new(), &done, &mut clock, "run r", 1_000_000).is_none());
}

#[test]
fn run_limit_takes_the_flag_then_the_environment_then_the_annotation() {
    let project = waiting("\"10m\"");
    assert_eq!(run_limit(&project, "main", Some("1s"), Some("2s")).unwrap(), Some(1_000));
    assert_eq!(run_limit(&project, "main", None, Some("2s")).unwrap(), Some(2_000));
    assert_eq!(run_limit(&project, "main", None, None).unwrap(), Some(600_000));
    assert_eq!(run_limit(&project, "main", Some("0"), Some("2s")).unwrap(), None);
    assert!(run_limit(&project, "main", Some("soon"), None).is_err());
    let open = waiting("0");
    assert_eq!(run_limit(&open, "main", None, None).unwrap(), None);
}

#[test]
fn a_hand_off_to_a_shorter_budget_binds_the_whole_run() {
    // `main` allows 10s and hands off to `child`, which allows 1s. The child's budget is the earliest deadline.
    let main = "/** Start. */\n@timeout(\"10s\")\nexport default function main() {\n  return @./child;\n}\n";
    let child = "/** Ask. */\n@timeout(\"1s\")\nexport default async function child() {\n  /** Ok? */\n  const ok: boolean = await request(`Ask`);\n  if (ok) {\n    return `ok`;\n  }\n  return `no`;\n}\n";
    let project = Project::from_sources(
        PathBuf::from("/p"),
        vec![(PathBuf::from("/p/main.rein"), main.to_string()), (PathBuf::from("/p/child.rein"), child.to_string())],
    );
    let answers = Answers::new();
    let first = step_of(&project, &answers);
    assert!(matches!(&first, StepResponse::Request { function, .. } if function == "child"), "{first:?}");
    let mut clock = Clock::start(0, Some(10_000));
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r", 0).is_none());
    assert!(enforce(&project, "main", &answers, &first, &mut clock, "run r", 999).is_none());
    let timeout = enforce(&project, "main", &answers, &first, &mut clock, "run r", 1_000).expect("timed out");
    let StepResponse::Error { budget, .. } = timeout else { panic!("not an error") };
    assert_eq!(budget.as_deref(), Some("function child"));
}
