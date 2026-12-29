use super::*;
use std::path::PathBuf;

fn project(files: &[(&str, &str)]) -> Project {
    let root = PathBuf::from("/p");
    Project::from_sources(
        root.clone(),
        files
            .iter()
            .map(|(n, t)| (root.join(n), t.to_string()))
            .collect(),
    )
}

fn one(body: &str, params: &str) -> Project {
    project(&[(
        "main.rein",
        &format!("/** M. */\n@timeout(0)\nexport default function main(\n{params}) {{\n{body}\n}}\n"),
    )])
}

#[test]
fn negation_swaps_yes_and_no() {
    let p = one(
        "  if (!ready) {\n    return `wait`;\n  }\n  return `go`;",
        "  /** Ready? */\n  ready: boolean,\n",
    );
    let g = flow(&p, "main");
    let edges: Vec<_> = g
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str(), e.label.as_deref()))
        .collect();
    assert_eq!(
        edges,
        vec![
            ("f0", "f0_0", None),
            ("f0_0", "f0_1", Some("no")),
            ("f0_0", "f0_2", Some("yes"))
        ]
    );
    assert_eq!(g.nodes[1].label, "Ready?\nready: boolean");
    assert_eq!(g.nodes[2].label, "wait");
}

#[test]
fn compare_labels_the_other_members() {
    let p = one(
        "  if (c !== \"x\") {\n    return `a`;\n  }\n  return `b`;",
        "  /** C? */\n  c: \"x\" | \"y\" | \"z\",\n",
    );
    let g = flow(&p, "main");
    assert_eq!(g.edges[1].label.as_deref(), Some("y / z"));
    assert_eq!(g.edges[2].label.as_deref(), Some("x"));
}

#[test]
fn compound_condition_is_one_condition_node() {
    let p = one(
        "  if (a && (b || !a)) {\n    return `one`;\n  }\n  return `two`;",
        "  /** A? */\n  a: boolean,\n  /** B? */\n  b: boolean,\n",
    );
    let g = flow(&p, "main");
    assert_eq!(g.nodes[1].kind, NodeKind::Condition);
    assert_eq!(g.nodes[1].label, "a && (b || !a)");
}

#[test]
fn unresolved_reference_is_its_own_node() {
    let p = one("  return @./gone;", "");
    let g = flow(&p, "main");
    assert_eq!(g.nodes[1].kind, NodeKind::Unresolved);
    assert!(mermaid(&g).contains("classDef unresolved"));
}

#[test]
fn mermaid_escapes_quotes_hashes_and_backticks() {
    let p = one("  return \"say \\\"hi\\\" #1 `x`\";", "");
    let text = mermaid(&flow(&p, "main"));
    assert!(
        text.contains("say #quot;hi#quot; #35;1 \u{2cb}x\u{2cb}"),
        "{text}"
    );
}

#[test]
fn a_backtick_in_a_question_with_a_line_break_has_no_markdown_code_span() {
    // Mermaid turns a backtick pair into a code span, which fails in a label with <br/>. The label must not hold one.
    let p = one(
        "  if (account == \"work\") {\n    return `a`;\n  }\n  return `b`;",
        "  /** Run `gh api user --jq .login` first? */\n  account: \"private\" | \"work\",\n",
    );
    let text = mermaid(&flow(&p, "main"));
    let label = text.lines().find(|l| l.contains("<br/>")).unwrap_or_default();
    assert!(label.contains("gh api user"), "{text}");
    assert!(!label.contains('`') && !label.contains("#96;"), "{text}");
}

#[test]
fn program_hand_off_is_an_edge_to_a_program_node() {
    let p = crate::program_fixture::with_program("return @pr-handling/main(pr=pr);");
    let g = flow(&p, "main");
    let node = g.nodes.iter().find(|n| n.kind == NodeKind::Program).expect("program node");
    assert_eq!(node.label, "@pr-handling/main");
    let edge = g.edges.iter().find(|e| e.to == node.id).expect("edge");
    assert_eq!(edge.kind, EdgeKind::Handoff);
    assert_eq!((edge.args[0].name.as_str(), edge.args[0].value.as_str()), ("pr", "pr"));
    let r = refs(&p, "main");
    assert!(r.nodes.iter().any(|n| n.kind == NodeKind::Program && n.label == "@pr-handling/main"));
    assert!(r.edges.iter().any(|e| e.kind == EdgeKind::Handoff && e.from == "f0"));
}

#[test]
fn double_equals_is_labelled_like_triple() {
    let params = "  /** C? */\n  c: \"x\" | \"y\" | \"z\",\n";
    let triple = one("  if (c === \"x\") {\n    return \"a\";\n  }\n  return \"b\";", params);
    let double = one("  if (c == \"x\") {\n    return \"a\";\n  }\n  return \"b\";", params);
    let labels = |p: &Project| flow(p, "main").nodes.iter().map(|n| n.label.clone()).collect::<Vec<_>>();
    assert_eq!(labels(&double), labels(&triple));
}

#[test]
fn walk_follows_a_compound_condition_and_stops_at_a_missing_answer() {
    let p = project(&[(
        "main.rein",
        "interface Input {\n  /** A? */\n  a: boolean;\n  /** B? */\n  b: boolean;\n}\n/** M. */\n@timeout(0)\nexport default function main({ a, b }: Input) {\n  if (a && b) {\n    return `one`;\n  }\n  return `two`;\n}\n",
    )]);
    let mut req = crate::step::StepRequest {
        version: crate::step::PROTOCOL_VERSION,
        entry: "main".into(),
        answers: Default::default(),
        flow: None,
        inputs: Default::default(),
        walk: false,
    };
    req.answers.insert("main.a".into(), "yes".into());
    req.answers.insert("main.b".into(), "no".into());
    let g = walk(&p, "main", &crate::step::step(&p, &req));
    assert_eq!(g.path, ["f0", "f0_0", "f0_2"]);
    let current = g.current.expect("current");
    assert_eq!((current.node.as_str(), current.kind), ("f0_2", "done"));
    assert_eq!(g.edges.iter().filter(|e| e.taken).count(), 2);

    req.answers.remove("main.b");
    let g = walk(&p, "main", &crate::step::step(&p, &req));
    assert_eq!(g.path, ["f0", "f0_0"]);
    assert_eq!(g.current.expect("current").key.as_deref(), Some("main.b"));
}

#[test]
fn await_is_a_request_node_with_a_call_edge_and_the_flow_goes_on() {
    let p = project(&[
        ("main.rein", "import { work } from \"./work\";\n\n/** M. */\n@timeout(0)\nexport default async function main() {\n  /** Done? */\n  const done: boolean = await work(task=`t`);\n\n  if (done) {\n    return `close`;\n  }\n\n  return `open`;\n}\n"),
        ("work.rein", "interface Input {\n  /** The task. */\n  task: string;\n  /** Ready? */\n  ready: boolean;\n}\n/** W. */\nexport default function work({ task, ready }: Input) {\n  if (ready) {\n    return `do ${task}`;\n  }\n\n  return `wait`;\n}\n"),
    ]);
    let g = flow(&p, "main");
    let node = g.nodes.iter().find(|n| n.kind == NodeKind::Request).expect("await node");
    assert_eq!(node.label, "await @./work\ndone: boolean");
    let call = g.edges.iter().find(|e| e.kind == EdgeKind::Call).expect("call edge");
    assert_eq!((call.from.as_str(), call.to.as_str()), (node.id.as_str(), "f1"));
    assert_eq!((call.args[0].name.as_str(), call.args[0].value.as_str()), ("task", "`t`"));
    assert!(g.edges.iter().any(|e| e.from == node.id && e.kind == EdgeKind::Flow), "the flow goes on from the answer");
    assert!(mermaid(&g).contains(&format!("{} ==>", node.id)), "{}", mermaid(&g));
    assert!(dot(&g).contains("style=bold"), "{}", dot(&g));
}

#[test]
fn walk_marks_the_call_that_step_walks_when_one_function_is_called_twice() {
    let p = project(&[
        ("main.rein", "import { fn } from \"./fn\";\n\n/** Found. */\ninterface Found {\n  /** Any? */\n  any: boolean;\n}\n\n/** Main. */\n@timeout(0)\nexport default async function main() {\n  /** First? */\n  const a: Found = await fn(subject=`first`);\n\n  /** Second? */\n  const b: Found = await fn(subject=`second`);\n\n  if (a.any) {\n    return `a`;\n  }\n\n  return `b`;\n}\n"),
        ("fn.rein", "import { leaf } from \"./leaf\";\n\n/** Fn. */\nexport default async function fn(\n  /** The subject. */\n  subject: string,\n) {\n  /** Inner? */\n  const ok: boolean = await leaf;\n\n  return `Fn ${subject} ends.`;\n}\n"),
        ("leaf.rein", "/** Leaf. */\nexport default function leaf(\n  /** Leaf ok? */\n  ok: boolean,\n) {\n  if (ok) {\n    return `Leaf ok.`;\n  }\n\n  return `Leaf not ok.`;\n}\n"),
    ]);
    // The text `rein step` gives, and the label of the node the graph marks current.
    let walk_of = |pairs: &[(&str, &str)]| {
        let mut req = crate::step::StepRequest {
            version: crate::step::PROTOCOL_VERSION,
            entry: "main".into(),
            answers: Default::default(),
            flow: None,
            inputs: Default::default(),
            walk: false,
        };
        for (k, v) in pairs {
            req.answers.insert(k.to_string(), v.to_string());
        }
        let response = crate::step::step(&p, &req);
        let StepResponse::Request { instruction, .. } = &response else { panic!("{response:?}") };
        let text = instruction.lines().next().unwrap_or_default().to_string();
        let g = walk(&p, "main", &response);
        let label = |id: &str| g.nodes.iter().find(|n| n.id == id).unwrap().label.clone();
        let current = label(&g.current.as_ref().expect("current").node);
        // The last outcome on the path is the text the callee ended with.
        let ended = g.path.iter().map(|id| label(id)).rfind(|l| l.starts_with("Leaf")).unwrap_or_default();
        assert_eq!(current, "await @./leaf\nok: boolean", "the request is asked at the caller's await");
        (text, ended)
    };
    // The walk is the call `main.a`. The answer of `main.b` sorts last, but the walk does not reach it.
    let (text, label) = walk_of(&[("main.a>fn.ok>leaf.ok", "yes"), ("main.b>fn.ok>leaf.ok", "no")]);
    assert_eq!((text.as_str(), label.as_str()), ("Leaf ok.", "Leaf ok."));
    // The review's answers: `main.a` is answered, so the walk is the call `main.b`.
    let review = [
        ("main.a>fn.ok>leaf.ok", "yes"),
        ("main.b>fn.ok>leaf.ok", "no"),
        ("main.a>fn.ok", "true"),
        ("main.a", r#"{"any": true}"#),
    ];
    let (text, label) = walk_of(&review);
    assert_eq!((text.as_str(), label.as_str()), ("Leaf not ok.", "Leaf not ok."));
}

#[test]
fn a_parameter_every_caller_passes_is_a_condition_not_a_question() {
    let kind_of_ok = |main: &str| {
        let g = flow(&project(&[("main.rein", main), ("two.rein", TWO_OK)]), "main");
        g.nodes.iter().find(|n| n.name.as_deref() == Some("ok")).map(|n| n.kind).unwrap()
    };
    assert_eq!(kind_of_ok(PASSES_OK), NodeKind::Condition);
    let bare = "import { two } from \"./two\";\n\n/** M. */\n@timeout(0)\nexport default function main() {\n  return two;\n}\n";
    assert_eq!(kind_of_ok(bare), NodeKind::Question);
    // Two callers, and only one passes `ok`: the other call asks it.
    let one_passes = "import { two } from \"./two\";\n\n/** M. */\n@timeout(0)\nexport default function main(\n  /** Go? */\n  go: boolean,\n) {\n  if (go) {\n    return two(ok=go);\n  }\n\n  return two;\n}\n";
    assert_eq!(kind_of_ok(one_passes), NodeKind::Question);
    // No caller: a run that starts at `two` asks it.
    assert_eq!(kind_of_ok("/** M. */\n@timeout(0)\nexport default function main() {\n  return `done`;\n}\n"), NodeKind::Question);
    // An `await` that passes it is a call site too.
    let awaits = "import { two } from \"./two\";\n\n/** M. */\n@timeout(0)\nexport default async function main(\n  /** Go? */\n  go: boolean,\n) {\n  /** Done? */\n  const done: boolean = await two(ok=go);\n\n  if (done) {\n    return `a`;\n  }\n\n  return `b`;\n}\n";
    assert_eq!(kind_of_ok(awaits), NodeKind::Condition);
}

#[test]
fn a_passed_union_is_a_condition_and_json_names_the_kind() {
    let main = "import { two } from \"./two\";\n\n/** M. */\n@timeout(0)\nexport default function main(\n  /** Size? */\n  size: \"s\" | \"l\",\n) {\n  return two(size=size);\n}\n";
    let two = "/** Two. */\nexport default function two(\n  /** Size? */\n  size: \"s\" | \"l\",\n) {\n  if (size === \"s\") {\n    return `small`;\n  }\n  return `large`;\n}\n";
    let g = flow(&project(&[("main.rein", main), ("two.rein", two)]), "main");
    let size = g.nodes.iter().find(|n| n.function == "two" && n.name.as_deref() == Some("size")).unwrap();
    assert_eq!(size.kind, NodeKind::Condition);
    let json = serde_json::to_value(&g).unwrap();
    let kinds: Vec<_> = json["nodes"].as_array().unwrap().iter().filter_map(|n| n["kind"].as_str()).collect();
    assert!(kinds.contains(&"condition"), "{kinds:?}");
}

const TWO_OK: &str = "/** Two. */\nexport default function two(\n  /** Ok? */\n  ok: boolean,\n) {\n  if (ok) {\n    return `yes`;\n  }\n  return `no`;\n}\n";
const PASSES_OK: &str = "import { two } from \"./two\";\n\n/** M. */\n@timeout(0)\nexport default function main(\n  /** Go? */\n  go: boolean,\n) {\n  return two(ok=go);\n}\n";

#[test]
fn the_entry_asks_its_parameter_even_when_a_caller_passes_it() {
    let back = "import { main } from \"./main\";\n\n/** Two. */\nexport default function two() {\n  return main(go=true);\n}\n";
    let main = "import { two } from \"./two\";\n\n/** M. */\n@timeout(0)\nexport default function main(\n  /** Go? */\n  go: boolean,\n) {\n  if (go) {\n    return `done`;\n  }\n  return two;\n}\n";
    let g = flow(&project(&[("main.rein", main), ("two.rein", back)]), "main");
    let go = g.nodes.iter().find(|n| n.name.as_deref() == Some("go")).unwrap();
    assert_eq!(go.kind, NodeKind::Question);
}

#[test]
fn a_condition_has_its_own_shape() {
    let g = flow(&project(&[("main.rein", PASSES_OK), ("two.rein", TWO_OK)]), "main");
    assert!(mermaid(&g).contains("{{\"Ok?"), "{}", mermaid(&g));
    assert!(dot(&g).contains("shape=hexagon"), "{}", dot(&g));
    // A compound test is a condition too, so it has the same shape.
    let g = flow(&one("  if (a && b) {\n    return `one`;\n  }\n  return `two`;", "  /** A? */\n  a: boolean,\n  /** B? */\n  b: boolean,\n"), "main");
    assert!(mermaid(&g).contains("{{\""), "{}", mermaid(&g));
    assert!(dot(&g).contains("shape=hexagon"), "{}", dot(&g));
}

#[test]
fn a_walk_reads_a_passed_value_and_marks_its_branch() {
    let p = project(&[("main.rein", PASSES_OK), ("two.rein", TWO_OK)]);
    let mut req = crate::step::StepRequest {
        version: crate::step::PROTOCOL_VERSION,
        entry: "main".into(),
        answers: Default::default(),
        flow: None,
        inputs: Default::default(),
        walk: false,
    };
    for go in ["no", "yes"] {
        req.answers.insert("main.go".into(), go.into());
        let g = walk(&p, "main", &crate::step::step(&p, &req));
        let ok = g.nodes.iter().find(|n| n.name.as_deref() == Some("ok")).unwrap();
        let taken: Vec<_> = g.edges.iter().filter(|e| e.from == ok.id && e.taken).map(|e| e.label.as_deref()).collect();
        assert_eq!(taken, [Some(go)]);
        let current = g.current.expect("current");
        assert_eq!(current.kind, "done");
        assert!(g.path.contains(&current.node), "{:?}", g.path);
    }
}

#[test]
fn const_is_a_condition_labelled_by_its_doc() {
    let p = one(
        "  /** Not ready? */\n  const waiting = !ready;\n  if (waiting) {\n    return `wait`;\n  }\n  return `go`;",
        "  /** Ready? */\n  ready: boolean,\n",
    );
    let g = flow(&p, "main");
    assert!(g
        .nodes
        .iter()
        .any(|n| n.label == "Not ready?\nwaiting: boolean" && n.kind == NodeKind::Condition));
}

#[test]
fn walk_marks_the_later_visit_of_a_retry_cycle() {
    let p = project(&[
        ("main.rein", "import { retry } from \"./retry\";\n\n/** Main. */\n@timeout(0)\nexport default async function main() {\n  /** Again? */\n  const again: boolean = await request(`x`);\n  if (again) {\n    return retry;\n  }\n  return `done`;\n}\n"),
        ("retry.rein", "import { main } from \"./main\";\n\n/** Retry. */\nexport default function retry() {\n  return main;\n}\n"),
    ]);
    let mut req = crate::step::StepRequest {
        version: crate::step::PROTOCOL_VERSION,
        entry: "main".into(),
        answers: Default::default(),
        flow: None,
        inputs: Default::default(),
        walk: false,
    };
    req.answers.insert("main.again".into(), "yes".into());
    req.answers.insert("main#2.again".into(), "no".into());
    let response = crate::step::step(&p, &req);
    assert!(matches!(response, StepResponse::Done { .. }), "{response:?}");
    let g = walk(&p, "main", &response);
    let current = g.current.expect("current").node;
    // The path shows the latest visit of each function: `main` ends in `done`, not in the hand-off to `retry`.
    let path: Vec<_> = g.path.iter().map(|id| g.nodes.iter().find(|n| &n.id == id).unwrap().label.as_str()).collect();
    assert_eq!(path, ["main", "request: `x`", "Again?\nagain: boolean", "done", "retry"]);
    assert_eq!(g.nodes.iter().find(|n| n.id == current).unwrap().label, "done");
}

#[test]
fn walk_marks_the_program_node_after_a_hand_off() {
    let p = crate::program_fixture::with_program("return @pr-handling/main(pr=pr);");
    let mut req = crate::step::StepRequest {
        version: crate::step::PROTOCOL_VERSION,
        entry: "main".into(),
        answers: Default::default(),
        flow: None,
        inputs: [("pr".to_string(), "x".to_string())].into(),
        walk: false,
    };
    // The walk waits inside the program, then ends there. The graph draws the program as one node.
    for done in [false, true] {
        if done {
            req.answers.insert("@pr-handling/main.draft".into(), "yes".into());
        }
        let response = crate::step::step(&p, &req);
        assert_eq!(matches!(response, StepResponse::Done { .. }), done, "{response:?}");
        let g = walk(&p, "main", &response);
        let current = g.current.expect("current").node;
        assert_eq!(g.nodes.iter().find(|n| n.id == current).unwrap().label, "@pr-handling/main");
    }
}
