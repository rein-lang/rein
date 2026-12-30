use super::*;
use crate::diagnostic::Severity;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

fn has(diags: &[Diagnostic], severity: Severity, part: &str) -> bool {
    diags
        .iter()
        .any(|d| d.severity == severity && d.message.contains(part))
}

/// Deletes its folder when it drops, so a test that fails before its end leaves no temp folder behind.
struct TempFolder(PathBuf);

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes a small project into a unique temp dir and returns its path.
fn temp_project(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("rein-core-{tag}-{}-{nanos}", std::process::id()));
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    write(
        "main.rein",
        "import { mergePr } from \"./merge_pr\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return mergePr;\n}\n",
    );
    write(
        "merge_pr.rein",
        "import { fix } from \"./ci/fix\";\nimport { nope } from \"./nope\";\n\n/** Merge a pull request. */\nexport default function mergePr(\n  /** CI status? */\n  ci: \"green\" | \"red\" | \"pending\",\n) {\n\
         switch (ci) {\n    case \"green\": return `merge`;\n    case \"red\": return fix;\n    case \"pending\": return nope;\n}\n}\n",
    );
    write(
        "ci/fix.rein",
        "import { merge_pr } from \"../merge_pr\";\n\n/** Fix red CI. */\nexport default function fixCi() {\n  return merge_pr;\n}\n",
    );
    write(
        "bad-name.rein",
        "/** x */\nexport default function bad() {\n  return `y`;\n}\n",
    );
    fs::create_dir_all(root.join("nested/deeper")).unwrap();
    root
}

#[test]
fn loads_checks_and_reports_cycles_and_unknown_imports() {
    let root = temp_project("load");
    let project = Project::load(&root).unwrap();
    let names: Vec<&str> = project.files.keys().map(String::as_str).collect();
    assert_eq!(names, ["bad-name", "ci/fix", "main", "merge_pr"]);

    let diags = project.check();
    let merge = &diags["merge_pr"];
    assert!(
        has(merge, Severity::Error, "cannot find function `@./nope`"),
        "{merge:?}"
    );
    assert!(
        has(
            merge,
            Severity::Warning,
            "reference cycle: merge_pr -> ci/fix -> merge_pr"
        ),
        "{merge:?}"
    );
    let fix = &diags["ci/fix"];
    assert!(
        has(
            fix,
            Severity::Warning,
            "reference cycle: ci/fix -> merge_pr -> ci/fix"
        ),
        "{fix:?}"
    );
    assert!(has(
        &diags["bad-name"],
        Severity::Error,
        "invalid function file name"
    ));
    assert!(has(
        &diags["bad-name"],
        Severity::Warning,
        "`bad-name` is not reachable from main"
    ));
    assert!(!has(fix, Severity::Warning, "not reachable"), "{fix:?}");
    assert!(project.project_diagnostics().is_empty());

    assert_eq!(project.references().len(), 3);
    fs::remove_dir_all(&root).unwrap();
}

/// Diagnostics for one in-memory file named `f`, in a project with a valid `main`.
fn check_one(src: &str) -> Vec<Diagnostic> {
    let root = PathBuf::from("/proj");
    let project = Project::from_sources(
        root.clone(),
        vec![
            (
                root.join("main.rein"),
                "import { f } from \"./f\";\n\n/** m */\n@timeout(0)\nexport default function main() { return f }\n".to_string(),
            ),
            (root.join("f.rein"), src.to_string()),
        ],
    );
    project.check().remove("f").unwrap()
}

#[test]
fn template_only_used_in_a_nested_call_is_bound_and_reachable() {
    let root = PathBuf::from("/proj");
    let project = Project::from_sources(
        root.clone(),
        vec![
            (root.join("main.rein"), "import { tpl } from \"./tpl\";\n\n/** m */\n@timeout(0)\nexport default function main() { return delegate(model=tpl(a=`x`), task=`task`) }\n".to_string()),
            (root.join("tpl.rein"), "/** t */\nexport default function tpl(\n  /** A */ a: string,\n) { return `Hi ${a}` }\n".to_string()),
        ],
    );
    assert!(project.bindings("main").contains_key("./tpl"));
    let diags = project.check();
    assert!(
        !has(&diags["tpl"], Severity::Warning, "not reachable"),
        "{:?}",
        diags["tpl"]
    );
}

#[test]
fn syntax_error_reports_only_the_syntax_error() {
    let diags = check_one("/** d */\nexport default function f(\n  /** A */ a: boolean,\n) { if (a) { return `1` } return )");
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].severity, Severity::Error);
}

#[test]
fn lex_error_reports_only_the_syntax_error() {
    let diags = check_one("/** abc");
    assert_eq!(diags.len(), 1, "{diags:?}");
}

#[test]
fn syntax_error_file_gets_no_cycle_warning() {
    let root = PathBuf::from("/proj");
    let project = Project::from_sources(
        root.clone(),
        vec![
            (
                root.join("main.rein"),
                "import { f } from \"./f\";\n\n/** m */\n@timeout(0)\nexport default function main() { return f }\n".to_string(),
            ),
            (
                root.join("f.rein"),
                "import { g } from \"./g\";\n\n/** d */\nexport default function f() { return g }\nreturn )".to_string(),
            ),
            (
                root.join("g.rein"),
                "import { f } from \"./f\";\n\n/** d */\nexport default function g() { return f }\n".to_string(),
            ),
        ],
    );
    let diags = project.check();
    assert_eq!(diags["f"].len(), 1, "{:?}", diags["f"]);
}

#[test]
fn unreadable_file_is_kept_with_read_error() {
    let root = temp_project("badutf8");
    fs::write(root.join("broken.rein"), [0xff, 0xfe, 0x00]).unwrap();
    let project = Project::load(&root).unwrap();
    let sf = project
        .get("broken")
        .expect("unreadable file is still loaded");
    assert!(sf.text.is_empty());
    assert_eq!(sf.parse_diagnostics.len(), 1, "{:?}", sf.parse_diagnostics);
    assert!(sf.parse_diagnostics[0]
        .message
        .starts_with("cannot read file: "));
    assert_eq!(sf.parse_diagnostics[0].span, Span::default());
    assert_eq!(project.check()["broken"].len(), 1);
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn follows_symlinks_and_survives_symlink_loops() {
    let root = temp_project("links");
    fs::write(
        root.join("real.rein"),
        "/** d */\nexport default function real() { return `x` }\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(root.join("real.rein"), root.join("alias.rein")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();
    let project = Project::load(&root).unwrap();
    assert!(project.get("alias").is_some());
    assert!(project.get("real").is_some());
    assert!(project.files.keys().all(|k| !k.starts_with("loop/")));
    fs::remove_dir_all(&root).unwrap();
}

/// A project of `main` plus the given (name, source) files, all in `/proj`.
fn project_of(files: &[(&str, &str)]) -> Project {
    let root = PathBuf::from("/proj");
    let mut sources = vec![(
        root.join("main.rein"),
        "/** m */\n@timeout(0)\nexport default function main() { return `m` }\n".to_string(),
    )];
    sources.extend(
        files
            .iter()
            .map(|(n, t)| (root.join(format!("{n}.rein")), t.to_string())),
    );
    Project::from_sources(root, sources)
}

#[test]
fn cycle_warns_on_every_return_on_the_cycle() {
    let project = project_of(&[
        (
            "main",
            "import { a } from \"./a\";\n\n/** m */\n@timeout(0)\nexport default function main() { return a }\n",
        ),
        (
            "a",
            "import { b } from \"./b\";\n\n/** d */\nexport default function a() { return b }\n",
        ),
        (
            "b",
            "import { c } from \"./c\";\n\n/** d */\nexport default function b() { return c }\n",
        ),
        (
            "c",
            "import { a } from \"./a\";\n\n/** d */\nexport default function c() { return a }\n",
        ),
        (
            "self",
            "import { self } from \"./self\";\n\n/** d */\nexport default function me() { return self }\n",
        ),
    ]);
    let diags = project.check();
    for name in ["a", "b", "c"] {
        assert!(
            has(&diags[name], Severity::Warning, "reference cycle"),
            "{name}: {:?}",
            diags[name]
        );
    }
    let cycle_count: usize = ["a", "b", "c"]
        .iter()
        .map(|n| {
            diags[*n]
                .iter()
                .filter(|d| d.message.contains("reference cycle"))
                .count()
        })
        .sum();
    assert_eq!(cycle_count, 3);
    assert!(
        has(
            &diags["self"],
            Severity::Warning,
            "reference cycle: self -> self"
        ),
        "{:?}",
        diags["self"]
    );
}

/// Cycle warnings of `files`, in a project whose `main` returns `@./a`.
fn cycle_warnings_of(files: &[(&str, &str)]) -> BTreeMap<String, Vec<Diagnostic>> {
    let mut all = vec![("main", "import { a } from \"./a\";\n\n/** m */\n@timeout(0)\nexport default function main() { return a }\n")];
    all.extend_from_slice(files);
    project_of(&all).check()
}

fn has_cycle_warning(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.message.contains("reference cycle"))
}

const SELF_AWAIT: &str = "import { a as a2 } from \"./a\";\n\n/** d */\nexport default async function a() {\n  /** Again? */\n  const again: boolean = await a2;\n  return `done`;\n}\n";
const GUARDED_SELF_AWAIT: &str = "import { a as a2 } from \"./a\";\n\n/** Recurse until the agent says stop. */\nexport default async function a(\n  /** Keep going? */\n  more: boolean,\n) {\n  if (!more) {\n    return `stopped`;\n  }\n  /** Again? */\n  const again: boolean = await a2;\n  return `done`;\n}\n";
const AWAIT_B: &str = "import { b } from \"./b\";\n\n/** d */\nexport default async function a() {\n  /** Ok? */\n  const ok: boolean = await b;\n  return `a`;\n}\n";
const AWAIT_A: &str = "import { a } from \"./a\";\n\n/** d */\nexport default async function b() {\n  /** Ok? */\n  const ok: boolean = await a;\n  return `b`;\n}\n";
const GUARDED_AWAIT_B: &str = "import { b } from \"./b\";\n\n/** d */\nexport default async function a(\n  /** A? */\n  go: boolean,\n) {\n  if (!go) {\n    return `a stop`;\n  }\n  /** Ok? */\n  const ok: boolean = await b;\n  return `a`;\n}\n";
const GUARDED_AWAIT_A: &str = "import { a } from \"./a\";\n\n/** d */\nexport default async function b(\n  /** B? */\n  go: boolean,\n) {\n  if (!go) {\n    return `b stop`;\n  }\n  /** Ok? */\n  const ok: boolean = await a;\n  return `b`;\n}\n";

#[test]
fn hand_off_self_cycle_still_warns() {
    // c1
    let diags = cycle_warnings_of(&[("a", "import { a as a2 } from \"./a\";\n\n/** d */\nexport default function a() { return a2 }\n")]);
    assert!(
        has(&diags["a"], Severity::Warning, "reference cycle: a -> a; Rein has no loops yet"),
        "{:?}",
        diags["a"]
    );
}

#[test]
fn hand_off_two_cycle_warns() {
    // c2
    let diags = cycle_warnings_of(&[
        ("a", "import { b } from \"./b\";\n\n/** d */\nexport default function a() { return b }\n"),
        ("b", "import { a } from \"./a\";\n\n/** d */\nexport default function b() { return a }\n"),
    ]);
    assert!(has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);
}

#[test]
fn self_await_without_a_question_warns() {
    // c3: the await is the first step, so every level asks the same key.
    let diags = cycle_warnings_of(&[("a", SELF_AWAIT)]);
    assert!(
        has(&diags["a"], Severity::Warning, "reference cycle: a -> a"),
        "{:?}",
        diags["a"]
    );
}

#[test]
fn self_await_after_a_question_is_not_warned() {
    // c10: the parameter is asked before the await, at each level.
    let diags = cycle_warnings_of(&[("a", GUARDED_SELF_AWAIT)]);
    assert!(!has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
}

/// A function `a` with the parameter `more`, whose self await passes `args`.
fn self_await_with(args: &str) -> String {
    GUARDED_SELF_AWAIT.replace("await a2;", &format!("await a2({args});"))
}

#[test]
fn self_await_that_forwards_its_parameter_warns() {
    // `more` keeps its value at each level, so no level asks a new question.
    let diags = cycle_warnings_of(&[("a", &self_await_with("more=more"))]);
    assert!(has(&diags["a"], Severity::Warning, "reference cycle: a -> a"), "{:?}", diags["a"]);
}

#[test]
fn self_await_that_passes_a_literal_is_not_warned() {
    // The new value can end the recursion.
    let diags = cycle_warnings_of(&[("a", &self_await_with("more=false"))]);
    assert!(!has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
}

#[test]
fn mutual_await_that_forwards_the_parameters_warns() {
    let a = GUARDED_AWAIT_B.replace("await b;", "await b(go=go);");
    let b = GUARDED_AWAIT_A.replace("await a;", "await a(go=go);");
    let diags = cycle_warnings_of(&[("a", &a), ("b", &b)]);
    assert!(has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);

    // One call that leaves the parameter to ask is enough to end the cycle.
    let diags = cycle_warnings_of(&[("a", &a), ("b", GUARDED_AWAIT_A)]);
    assert!(!has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(!has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);
}

#[test]
fn const_before_self_await_keeps_the_question_from_the_parameter() {
    // A const is never asked, so it neither hides nor adds a question: the boolean parameter still is one.
    let src = "import { a as a2 } from \"./a\";\n\n/** Recurse. */\nexport default async function a(\n  /** Keep going? */\n  more: boolean,\n) {\n  /** Stop? */\n  const stop = !more;\n  if (stop) {\n    return `stopped`;\n  }\n  /** Again? */\n  const again: boolean = await a2;\n  return `done`;\n}\n";
    let diags = cycle_warnings_of(&[("a", src)]);
    assert!(!has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
}

#[test]
fn const_before_self_await_without_a_question_still_warns() {
    // Only a text parameter: the const asks nothing, so the await is still the first question at each level.
    let src = "import { a as a2 } from \"./a\";\n\n/** Recurse. */\nexport default async function a(\n  /** Name. */\n  name: string,\n) {\n  /** Same? */\n  const same = name === \"x\";\n  /** Again? */\n  const again: boolean = await a2;\n  return `done`;\n}\n";
    let diags = cycle_warnings_of(&[("a", src)]);
    assert!(has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
}

#[test]
fn mutual_await_without_a_question_warns() {
    // c4
    let diags = cycle_warnings_of(&[("a", AWAIT_B), ("b", AWAIT_A)]);
    assert!(has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);
}

#[test]
fn mutual_await_after_questions_is_not_warned() {
    // c11
    let diags = cycle_warnings_of(&[("a", GUARDED_AWAIT_B), ("b", GUARDED_AWAIT_A)]);
    assert!(!has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(!has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);
}

#[test]
fn hand_off_then_await_without_a_question_warns() {
    // c5: a returns b, and b awaits a with no question before it.
    let diags = cycle_warnings_of(&[
        ("a", "import { b } from \"./b\";\n\n/** d */\nexport default function a() { return b }\n"),
        ("b", AWAIT_A),
    ]);
    assert!(has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);
}

#[test]
fn hand_off_cycle_with_an_await_elsewhere_warns() {
    // c6: the await is not on the cycle, and the two returns replay the same answers.
    let diags = cycle_warnings_of(&[
        ("a", "import { c } from \"./c\";\nimport { b } from \"./b\";\n\n/** d */\nexport default async function a() {\n  /** Ok? */\n  const ok: boolean = await c;\n  return b;\n}\n"),
        ("b", "import { a } from \"./a\";\n\n/** d */\nexport default function b() { return a }\n"),
        ("c", "/** d */\nexport default function c() { return `c` }\n"),
    ]);
    assert!(has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);
}

#[test]
fn await_without_a_cycle_is_not_warned() {
    // c7
    let diags = cycle_warnings_of(&[("a", "/** d */\nexport default function a() { return `f` }\n")]);
    assert!(!has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
}

#[test]
fn await_answer_does_not_count_as_a_question_before_its_own_edge() {
    // c8: `ok` is the answer to the await, so it comes after the edge.
    let diags = cycle_warnings_of(&[
        ("a", AWAIT_B),
        ("b", "import { a } from \"./a\";\n\n/** d */\nexport default function b() { return a }\n"),
    ]);
    assert!(has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
    assert!(has_cycle_warning(&diags["b"]), "{:?}", diags["b"]);
}

#[test]
fn mixed_cycle_without_a_question_warns() {
    // c9: one await edge, but no question before any edge.
    let diags = cycle_warnings_of(&[
        ("a", "import { b } from \"./b\";\n\n/** d */\nexport default function a() { return b }\n"),
        ("b", "import { c } from \"./c\";\n\n/** d */\nexport default async function b() {\n  /** Ok? */\n  const ok: boolean = await c;\n  return `b`;\n}\n"),
        ("c", "import { a } from \"./a\";\n\n/** d */\nexport default function c() { return a }\n"),
    ]);
    for name in ["a", "b", "c"] {
        assert!(has_cycle_warning(&diags[name]), "{name}: {:?}", diags[name]);
    }
}

#[test]
fn request_answer_before_the_await_is_a_question() {
    // A `request` answer above the await asks a new key at each level.
    let diags = cycle_warnings_of(&[(
        "a",
        "import { a as a2 } from \"./a\";\n\n/** d */\nexport default async function a() {\n  /** Checked? */\n  const checked: boolean = await request(`Check the thing.`);\n  /** Again? */\n  const again: boolean = await a2;\n  return `done`;\n}\n",
    )]);
    assert!(!has_cycle_warning(&diags["a"]), "{:?}", diags["a"]);
}

#[test]
fn missing_main_is_a_project_error() {
    let root = PathBuf::from("/proj");
    let project = Project::from_sources(
        root.clone(),
        vec![(
            root.join("f.rein"),
            "/** d */\nexport default function f() { return `x` }".into(),
        )],
    );
    let errs = project.project_diagnostics();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].severity, Severity::Error);
    assert_eq!(
        errs[0].message,
        "project has no main.rein; it is the agent's entry point"
    );
    assert_eq!(project.marker_path(), root.join("main.rein"));
    // Without main, nothing is reported as unreachable.
    assert!(!has(
        &project.check()["f"],
        Severity::Warning,
        "not reachable"
    ));
}

#[test]
fn unreachable_function_is_a_warning() {
    let project = project_of(&[
        (
            "main",
            "import { used } from \"./used\";\n\n/** m */\n@timeout(0)\nexport default function main() { return used }\n",
        ),
        (
            "used",
            "import { leaf } from \"./deep/leaf\";\n\n/** u */\nexport default function used() { return leaf }\n",
        ),
        (
            "deep/leaf",
            "/** l */\nexport default function leaf() { return `ok` }\n",
        ),
        (
            "orphan",
            "/** o */\nexport default function orphan() { return `alone` }\n",
        ),
    ]);
    let diags = project.check();
    assert!(has(
        &diags["orphan"],
        Severity::Warning,
        "`orphan` is not reachable from main"
    ));
    assert!(!has(
        &diags["deep/leaf"],
        Severity::Warning,
        "not reachable"
    ));
    assert!(!has(&diags["used"], Severity::Warning, "not reachable"));
    assert!(project.project_diagnostics().is_empty());
}

/// `main` passes `after` as a callback only, and `after` calls `leaf`. Nothing uses `orphan`.
#[test]
fn a_function_passed_as_a_callback_is_reachable() {
    let root = PathBuf::from("/proj");
    let file = |name: &str, text: &str| (root.join(format!("{name}.rein")), text.to_string());
    let project = Project::from_sources(
        root.clone(),
        vec![
            file("main", "/** M. */\n@timeout(0)\nexport default function main() {\n  return @./handle(then=@./after);\n}\n"),
            file("handle", "/** H. */\nexport default function handle(\n  /** Next. */\n  then: @,\n) {\n  return then;\n}\n"),
            file("after", "/** A. */\nexport default function after() {\n  return @./leaf;\n}\n"),
            file("leaf", "/** L. */\nexport default function leaf() {\n  return `ok`;\n}\n"),
            file("orphan", "/** O. */\nexport default function orphan() {\n  return `alone`;\n}\n"),
        ],
    );
    let diags = project.check();
    for name in ["handle", "after", "leaf"] {
        assert!(!has(&diags[name], Severity::Warning, "not reachable"), "{name}: {:?}", diags[name]);
    }
    assert!(has(&diags["orphan"], Severity::Warning, "`orphan` is not reachable from main"), "{:?}", diags["orphan"]);
}

#[test]
fn main_with_syntax_error_skips_reachability() {
    let root = PathBuf::from("/proj");
    let project = Project::from_sources(
        root.clone(),
        vec![
            (
                root.join("main.rein"),
                "/** m */\n@timeout(0)\nexport default function main() { return )".to_string(),
            ),
            (
                root.join("orphan.rein"),
                "/** o */\nexport default function orphan() { return `alone` }\n".to_string(),
            ),
        ],
    );
    assert!(!has(
        &project.check()["orphan"],
        Severity::Warning,
        "not reachable"
    ));
}

#[test]
fn import_paths_resolve_relative_to_the_importing_file() {
    let project = project_of(&[
        ("ci/fix", ""),
        ("ci/deeper", ""),
        ("merge_pr", ""),
        ("ci/sub/leaf", ""),
        ("top", ""),
    ]);
    assert_eq!(
        project.resolve("ci/fix", "../merge_pr").unwrap(),
        "merge_pr"
    );
    assert_eq!(project.resolve("ci/fix", "./deeper").unwrap(), "ci/deeper");
    assert_eq!(project.resolve("ci/sub/leaf", "../../top").unwrap(), "top");
    assert_eq!(
        project.resolve("ci/sub/leaf", "./../deeper").unwrap(),
        "ci/deeper"
    );
    assert_eq!(project.resolve("main", "./top").unwrap(), "top");
}

#[test]
fn import_path_errors() {
    let project = project_of(&[("ci/fix", ""), ("top", "")]);
    assert_eq!(
        project.resolve("ci/fix", "./missing").unwrap_err(),
        "cannot find function `@./missing`"
    );
    assert_eq!(
        project.resolve("ci/fix", "top").unwrap_err(),
        "a file path is relative: write `import { name } from \"./top\"`"
    );
    assert_eq!(
        project.resolve("ci/fix", "./top.rein").unwrap_err(),
        "references have no extension"
    );
    assert_eq!(
        project.resolve("ci/fix", "./top.js").unwrap_err(),
        "references have no extension"
    );
    // From ci/fix the directory is `ci`; two steps up leaves the root.
    assert_eq!(
        project.resolve("ci/fix", "../../top").unwrap_err(),
        "the path \"../../top\" leaves the project root"
    );
    assert_eq!(
        project.resolve("top", "../top").unwrap_err(),
        "the path \"../top\" leaves the project root"
    );
}

#[test]
fn import_outside_root_is_reported_by_the_checker() {
    let project = project_of(&[(
        "ci/fix",
        "import { outside } from \"../../outside\";\n\n/** d */\nexport default function fix() { return outside }\n",
    )]);
    let diags = project.check();
    assert!(
        has(&diags["ci/fix"], Severity::Error, "leaves the project root"),
        "{:?}",
        diags["ci/fix"]
    );
}

#[test]
fn subdirectory_with_main_is_another_flow() {
    let root = temp_project("nested");
    fs::write(
        root.join("nested/main.rein"),
        "/** n */\nexport default function n() { return `n` }\n",
    )
    .unwrap();
    fs::write(
        root.join("nested/x.rein"),
        "/** x */\nexport default function x() { return `x` }\n",
    )
    .unwrap();
    let project = Project::load(&root).unwrap();
    assert!(
        project.get("nested/x").is_none(),
        "{:?}",
        project.files.keys().collect::<Vec<_>>()
    );
    assert!(project.get("ci/fix").is_some());
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn find_root_walks_from_the_link_not_its_target() {
    let a = temp_project("link-a");
    let b = temp_project("link-b");
    std::os::unix::fs::symlink(b.join("ci/fix.rein"), a.join("link.rein")).unwrap();
    assert_eq!(Project::find_root(&a.join("link.rein")), a);
    fs::remove_dir_all(&a).unwrap();
    fs::remove_dir_all(&b).unwrap();
}

#[test]
fn find_root_walks_up_to_main() {
    let root = fs::canonicalize(temp_project("root")).unwrap();
    assert_eq!(Project::find_root(&root.join("nested/deeper")), root);
    assert_eq!(Project::find_root(&root.join("ci/fix.rein")), root);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn template_called_from_main_is_reachable_and_drawn() {
    let project = project_of(&[
        ("main", "import { tpl } from \"./tpl\";\n\n/** m */\n@timeout(0)\nexport default function main(\n  /** C */ c: \"x\" | \"y\",\n) {\n  if (c === \"x\") { return tpl(a=`a`, b=`b`) } return tpl(b=`d`, a=`c`) \n}\n"),
        ("tpl", "/** t */\nexport default function tpl(\n  /** A */ a: string,\n  /** B */ b: string,\n) { return `${a} ${b}` }\n"),
    ]);
    let diags = project.check();
    assert!(
        !has(&diags["tpl"], Severity::Warning, "not reachable"),
        "{:?}",
        diags["tpl"]
    );
    assert!(project
        .references()
        .contains(&("main".to_string(), "tpl".to_string())));
}

#[test]
fn a_shared_struct_binds_in_every_function_that_names_it() {
    let ticket = "/** A ticket. */\nexport default interface Ticket {\n  /** Title. */\n  title: string;\n  /** VIP? */\n  vip: boolean;\n}\n";
    let a = "import { Ticket } from \"./ticket.struct\";\n\n/** A. */\nexport default function a({ title, vip }: Ticket) {\n  if (vip) { return `VIP ${title}` }\n  return `Plain ${title}`\n}\n";
    let b = "import { Ticket } from \"../ticket.struct\";\nimport { a } from \"../a\";\n\n/** B. */\nexport default function b({ vip, title }: Ticket) {\n  if (vip) { return `x` }\n  return a(title=title)\n}\n";
    let m = "import { b } from \"./sub/b\";\n\n/** m */\n@timeout(0)\nexport default function main() { return b(title=`t`) }\n";
    let project = project_of(&[
        ("ticket.struct", ticket),
        ("a", a),
        ("sub/b", b),
        ("main", m),
    ]);

    let input_names = |name: &str| -> Vec<String> {
        project
            .get(name)
            .unwrap()
            .function
            .inputs
            .iter()
            .map(|i| i.name.value.clone())
            .collect()
    };
    assert_eq!(input_names("a"), ["title", "vip"]);
    assert_eq!(input_names("sub/b"), ["title", "vip"]);

    let diags = project.check();
    for (name, ds) in &diags {
        assert!(
            !ds.iter().any(|d| d.severity == Severity::Error),
            "{name} has an error: {ds:?}"
        );
    }
    assert!(
        !has(&diags["ticket.struct"], Severity::Warning, "not reachable"),
        "{:?}",
        diags["ticket.struct"]
    );

    let fns: Vec<&str> = project.functions().map(|(n, _)| n.as_str()).collect();
    assert!(fns.contains(&"a"), "{fns:?}");
    assert!(!fns.contains(&"ticket.struct"), "{fns:?}");
}

#[test]
fn a_missing_shared_struct_is_an_error() {
    let project = project_of(&[(
        "f",
        "/** f */\nexport default function f({ x }: @./nope) { return `x` }\n",
    )]);
    assert!(has(
        &project.check()["f"],
        Severity::Error,
        "cannot find struct `@./nope`; a shared struct is a `nope.struct.rein` file"
    ));
}

/// A function file of exactly `lines` lines: the `export default` line, comment lines, a return, and `}`.
fn function_of(lines: usize) -> String {
    let mut text = String::from("/** Long. */\nexport default function long() {\n");
    for _ in 0..lines - 3 {
        text.push_str("  // a step\n");
    }
    text.push_str("  return `done`;\n}\n");
    text
}

/// Line-limit errors of the function `long` in a project of `main` and `long`.
fn length_errors(text: &str) -> Vec<Diagnostic> {
    project_of(&[("long", text)])
        .check()
        .remove("long")
        .unwrap()
        .into_iter()
        .filter(|d| d.message.contains(" lines; the limit is "))
        .collect()
}

#[test]
fn exactly_40_lines_passes_and_the_doc_comment_does_not_count() {
    assert!(length_errors(&function_of(40)).is_empty());
    let with_doc = format!("/**\n * One.\n * Two.\n * Three.\n */\n{}", function_of(40));
    assert!(length_errors(&with_doc).is_empty());
}

#[test]
fn forty_one_lines_fails_on_the_header() {
    let text = function_of(41);
    let errors = length_errors(&text);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let d = &errors[0];
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(
        d.message,
        "function `long` has 41 lines; the limit is 40. Move part of it into its own function and import it by name"
    );
    assert_eq!(
        &text[d.span.start..d.span.end],
        "export default function long"
    );
}

/// A flow root in a temp dir: `main.rein`, the given `long.rein`, and an optional `rein.json`.
fn flow_of(tag: &str, manifest: Option<&str>, long: &str) -> Project {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("rein-core-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("main.rein"),
        "import { long } from \"./long\";\n\n/** m */\n@timeout(0)\nexport default function main() { return long }\n",
    )
    .unwrap();
    fs::write(root.join("long.rein"), long).unwrap();
    if let Some(m) = manifest {
        fs::write(root.join("rein.json"), m).unwrap();
    }
    let project = Project::load(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    project
}

/// A flow root in a temp dir: `main.rein`, a `long.rein` of `lines` lines, and an optional `rein.json`.
fn flow_with_manifest(tag: &str, manifest: Option<&str>, lines: usize) -> Project {
    flow_of(tag, manifest, &function_of(lines))
}

#[test]
fn manifest_sets_the_line_limit() {
    let project = flow_with_manifest("limit-ok", Some(r#"{"maxFunctionLines": 60}"#), 41);
    assert_eq!(project.max_function_lines, 60);
    assert!(project.manifest_diagnostics().is_empty());
    assert!(length_lines(&project).is_empty());

    let project = flow_with_manifest("limit-over", Some(r#"{"maxFunctionLines": 60}"#), 61);
    let errors = length_lines(&project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("function `long` has 61 lines; the limit is 60."),
        "{errors:?}"
    );
}

#[test]
fn no_manifest_uses_the_default_limit() {
    let project = flow_with_manifest("limit-none", None, 41);
    assert_eq!(project.max_function_lines, 40);
    assert_eq!(length_lines(&project).len(), 1);
}

#[test]
fn invalid_line_limit_is_a_manifest_error_and_the_default_applies() {
    for value in ["0", "-1", "1.5", "\"60\"", "null"] {
        let manifest = format!(r#"{{"maxFunctionLines": {value}}}"#);
        let project = flow_with_manifest("limit-bad", Some(&manifest), 41);
        assert_eq!(project.max_function_lines, 40, "{value}");
        let errors = project.manifest_diagnostics();
        assert_eq!(errors.len(), 1, "{value}: {errors:?}");
        assert_eq!(errors[0].severity, Severity::Error);
        assert!(
            errors[0].message.starts_with(
                "`maxFunctionLines` in rein.json must be a positive integer, such as 40; found "
            ),
            "{value}: {}",
            errors[0].message
        );
    }
}

/// The line-limit error texts of the project's functions.
fn length_lines(project: &Project) -> Vec<String> {
    project
        .check()
        .into_values()
        .flatten()
        .map(|d| d.message)
        .filter(|m| m.contains(" lines; the limit is "))
        .collect()
}

#[test]
fn struct_files_are_not_checked_for_length() {
    let mut text = String::from("/** Ticket. */\nexport default interface Ticket {\n  /** Category? */\n  category: boolean;\n");
    text.push_str(&"\n".repeat(60));
    text.push_str("}\n");
    let project = project_of(&[("ticket.struct", text.as_str())]);
    assert!(!project.check()["ticket.struct"]
        .iter()
        .any(|d| d.message.contains(" lines; the limit is ")));
}

fn errors(project: &Project) -> Vec<String> {
    let all = &project.check()["main"];
    all.iter().filter(|d| d.severity == Severity::Error).map(|d| d.message.clone()).collect()
}

#[test]
fn program_hand_off_with_string_args_is_clean() {
    let p = crate::program_fixture::with_program("return @pr-handling/main(pr=pr);");
    assert_eq!(errors(&p), Vec::<String>::new());
    let bare = crate::program_fixture::with_program("return @pr-handling(pr=pr);");
    assert_eq!(errors(&bare), Vec::<String>::new());
}

#[test]
fn unknown_program_is_an_error_naming_it() {
    let mut p = crate::program_fixture::with_program("return @pr-handlng/main(pr=pr);");
    p.link_programs(&|name| Err(format!("unknown program `{name}`; run `rein list` to list programs")));
    assert_eq!(errors(&p), ["unknown program `pr-handlng`; run `rein list` to list programs"]);
    let unlinked = Project::from_sources(
        PathBuf::from("/p"),
        vec![(PathBuf::from("/p/main.rein"), "/** M. */\n@timeout(0)\nexport default function main() {\n  return @nope;\n}\n".into())],
    );
    assert_eq!(errors(&unlinked), ["cannot find program `nope`; run `rein list` to list programs"]);
}

#[test]
fn a_type_import_alone_names_a_program() {
    let typed = project_of(&[("main", "import { Message } from \"review-handler/message.struct\";\n\n/** A. */\n@timeout(0)\nexport default function main({ summary }: Message) {\n  return `S ${summary}`;\n}\n")]);
    assert!(typed.names_programs());
    let plain = project_of(&[("main", "/** A. */\n@timeout(0)\nexport default function main() {\n  return `x`;\n}\n")]);
    assert!(!plain.names_programs());
}

#[test]
fn a_program_that_cannot_be_read_names_it_once() {
    let mut p = crate::program_fixture::with_program("return @gone-prog/main(pr=pr);");
    p.link_programs(&|name| {
        Ok(crate::flows::Flow {
            name: name.into(),
            scope: crate::flows::Scope::User,
            root: PathBuf::from("/no/such/rein-program"),
            description: String::new(),
            entry: "main".into(),
            shadowed_by: None,
            version: None,
            engines_rein: None,
        })
    });
    let msgs = errors(&p);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("program `gone-prog`: cannot read its files: "), "{msgs:?}");
    assert_eq!(msgs[0].matches("program `gone-prog`").count(), 1, "{msgs:?}");
}

#[test]
fn program_hand_off_checks_argument_names_and_function() {
    let p = crate::program_fixture::with_program("return @pr-handling/main(url=pr);");
    let msgs = errors(&p);
    assert!(msgs.iter().any(|m| m.contains("`url` is not a parameter of `@pr-handling/main`; parameters are pr")), "{msgs:?}");
    let missing = crate::program_fixture::with_program("return @pr-handling/main;");
    assert_eq!(errors(&missing), ["`@pr-handling/main` takes 3 arguments, got 0; pass `pr`, `draft` and `task`"]);
    let nofn = crate::program_fixture::with_program("return @pr-handling/other(pr=pr);");
    assert_eq!(
        errors(&nofn),
        ["`@pr-handling/other` reaches inside program `pr-handling`; import its entry from `pr-handling` instead. If `other` must run alone, move it to its own program: https://rein-lang.com/docs/call-programs-by-entry"]
    );
}

#[test]
fn program_references_are_not_in_project_edges() {
    let p = crate::program_fixture::with_program("return @pr-handling/main(pr=pr);");
    assert!(p.references().is_empty());
    assert_eq!(p.program_refs(), [("main".to_string(), "pr-handling/main".to_string())]);
}

/// A function `long` whose return line has `width` characters. The string repeats `fill`.
fn function_with_line(width: usize, fill: char) -> String {
    // `  return "` is 10 characters and `";` is 2.
    let text: String = std::iter::repeat_n(fill, width - 12).collect();
    format!("/** Long. */\nexport default function long() {{\n  return `{text}`;\n}}\n")
}

const WIDTH_81: &str = "line has 81 characters; the limit is 80. Break the line; a long text can be a template (backticks) that spans lines";

/// Line-length errors of the file `long` in a project of `main` and `long`.
fn width_errors(text: &str) -> Vec<Diagnostic> {
    project_of(&[("long", text)])
        .check()
        .remove("long")
        .unwrap()
        .into_iter()
        .filter(|d| d.message.contains(" characters; the limit is "))
        .collect()
}

/// The line-length error texts of the project's files.
fn width_lines(project: &Project) -> Vec<String> {
    project
        .check()
        .into_values()
        .flatten()
        .map(|d| d.message)
        .filter(|m| m.contains(" characters; the limit is "))
        .collect()
}

#[test]
fn exactly_80_characters_pass_and_81_fail_on_the_overflow() {
    assert!(width_errors(&function_with_line(80, 'a')).is_empty());
    let text = function_with_line(81, 'a');
    let errors = width_errors(&text);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].severity, Severity::Error);
    assert_eq!(errors[0].message, WIDTH_81);
    assert_eq!(&text[errors[0].span.start..errors[0].span.end], ";");
}

#[test]
fn line_length_counts_characters_not_bytes() {
    // `é` is 2 bytes, so the 80-character line is 149 bytes.
    assert!(width_errors(&function_with_line(80, 'é')).is_empty());
    let text = function_with_line(81, 'é');
    let errors = width_errors(&text);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].message, WIDTH_81);
    assert_eq!(&text[errors[0].span.start..errors[0].span.end], ";");
    // A tab is one character.
    assert!(width_errors(&function_with_line(80, '\t')).is_empty());
}

#[test]
fn manifest_sets_the_line_length_limit() {
    let manifest = Some(r#"{"maxLineLength": 120}"#);
    let project = flow_of("width-ok", manifest, &function_with_line(120, 'a'));
    assert_eq!(project.max_line_length, 120);
    assert!(project.manifest_diagnostics().is_empty());
    assert!(width_lines(&project).is_empty());

    let project = flow_of("width-over", manifest, &function_with_line(121, 'a'));
    let errors = width_lines(&project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("line has 121 characters; the limit is 120. Break the line"), "{errors:?}");
}

#[test]
fn invalid_line_length_is_a_manifest_error_and_the_default_applies() {
    for value in ["0", "-1", "1.5", "\"120\"", "null"] {
        let manifest = format!(r#"{{"maxLineLength": {value}}}"#);
        let project = flow_of("width-bad", Some(&manifest), &function_with_line(81, 'a'));
        assert_eq!(project.max_line_length, 80, "{value}");
        let errors = project.manifest_diagnostics();
        assert_eq!(errors.len(), 1, "{value}: {errors:?}");
        assert!(
            errors[0].message.starts_with("`maxLineLength` in rein.json must be a positive integer, such as 80; found "),
            "{value}: {}",
            errors[0].message
        );
        assert_eq!(width_lines(&project), [WIDTH_81], "{value}");
    }
}

#[test]
fn one_manifest_sets_both_limits() {
    let manifest = Some(r#"{"maxFunctionLines": 60, "maxLineLength": 0}"#);
    let project = flow_of("both", manifest, &function_of(41));
    assert_eq!(project.max_function_lines, 60);
    assert_eq!(project.max_line_length, 80);
    assert_eq!(project.manifest_diagnostics().len(), 1);
}

#[test]
fn struct_files_are_checked_for_line_length() {
    let doc = "x".repeat(70);
    let text = format!("/** Ticket. */\nexport default interface Ticket {{\n  /** {doc} */\n  category: boolean;\n}}\n");
    let project = project_of(&[("ticket.struct", text.as_str())]);
    let errors: Vec<_> = project.check()["ticket.struct"].iter().map(|d| d.message.clone()).collect();
    assert!(!errors.iter().any(|m| m.contains(" characters; the limit is ")), "{errors:?}");
    let text = text.replace(&doc, &"x".repeat(72));
    let project = project_of(&[("ticket.struct", text.as_str())]);
    assert!(project.check()["ticket.struct"].iter().any(|d| d.message.starts_with("line has 81 characters")));
}

#[test]
fn a_missing_blank_line_around_an_if_is_a_warning_not_an_error() {
    let text = "/** Long. */\nexport default function long(/** A? */ a: boolean) {\n  if (a) {\n    return `yes`;\n  }\n  return `no`;\n}\n";
    let project = project_of(&[("long", text)]);
    let diags = &project.check()["long"];
    assert!(has(diags, Severity::Warning, "add an empty line after the `if` block"), "{diags:?}");
    assert!(!diags.iter().any(|d| d.severity == Severity::Error), "{diags:?}");
}

/// A function named `name` with a boolean question `a`: it returns `yes` when `a` holds, else `no`.
fn branch(name: &str, yes: &str, no: &str) -> String {
    format!(
        "/** {name} */\nexport default function {name}(\n  /** A? */\n  a: boolean,\n) {{\n  if (a) {{\n    return {yes};\n  }}\n  return {no};\n}}\n"
    )
}

#[test]
fn a_function_with_one_caller_belongs_in_the_caller_folder() {
    let leaf = |body: &str| format!("/** l */\nexport default function leaf() {{ return {body} }}\n");
    let ticket = "/** A ticket. */\nexport default interface Ticket {\n  /** The ticket id. */\n  id: string;\n}\n";
    let files = [
        ("main", branch("main", "@./merge", "@./shared")),
        ("merge", branch("merge", "@./steps/fix_ci", "@./merge/done")),
        ("merge/done", leaf("@../shared")),
        ("steps/fix_ci", leaf("`fixed`")),
        ("shared", leaf("`shared`")),
        ("ticket.struct", ticket.to_string()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let project = project_of(&files);
    let diags = project.check();
    let warning = "`steps/fix_ci` is only called by `merge`; move it to `merge/fix_ci.rein` so the folders show the process";
    assert!(has(&diags["steps/fix_ci"], Severity::Warning, warning), "{:?}", diags["steps/fix_ci"]);
    assert_eq!(project.nest_target("steps/fix_ci").as_deref(), Some("merge/fix_ci"));
    // A callee of the entry stays at the root, a callee already in its caller's folder is in place, a function
    // with two callers is shared, and a struct is not a function.
    for name in ["main", "merge", "merge/done", "shared", "ticket.struct"] {
        assert!(!has(&diags[name], Severity::Warning, "folders show the process"), "{name}: {:?}", diags[name]);
        assert_eq!(project.nest_target(name), None, "{name}");
    }
}

#[test]
fn a_function_called_only_by_the_entry_belongs_at_the_root() {
    let project = project_of(&[
        ("main", "import { review } from \"./security/review\";\n\n/** m */\n@timeout(0)\nexport default function main() { return review }\n"),
        ("security/review", "/** r */\nexport default function review() { return `ok` }\n"),
    ]);
    let warning = "`security/review` is only called by `main`; move it to `review.rein` so the folders show the process";
    assert!(has(&project.check()["security/review"], Severity::Warning, warning));
    assert_eq!(project.nest_target("security/review").as_deref(), Some("review"));
}

#[test]
fn the_nesting_warning_says_a_move_changes_keys_and_not_program_references() {
    let project = project_of(&[
        ("main", "import { a } from \"./a\";\n\n/** m */\n@timeout(0)\nexport default function main() { return a }\n"),
        ("a", "import { leaf } from \"./steps/leaf\";\n\n/** a */\nexport default function a() { return leaf }\n"),
        ("steps/leaf", "/** l */\nexport default function leaf() { return `ok` }\n"),
    ]);
    let tail = "The move changes its answer keys";
    let warning = &project.check()["steps/leaf"];
    assert!(has(warning, Severity::Warning, tail), "{warning:?}");
    assert!(!has(warning, Severity::Warning, "breaks"), "{warning:?}");
}

#[test]
fn a_named_import_of_a_missing_struct_names_the_import_form() {
    let project = project_of(&[(
        "f",
        "import { Message } from \"./message.struct\";\n/** f */\nexport default function f({ x }: Message) { return `x` }\n",
    )]);
    let text = "cannot find struct `./message.struct`; add a `message.struct.rein` file that holds `export default interface Message`";
    assert!(has(&project.check()["f"], Severity::Error, text), "{:?}", project.check()["f"]);
}

#[test]
fn a_named_import_of_a_missing_struct_gives_the_import_error_on_the_path() {
    let project = project_of(&[(
        "f",
        "import { Message } from \"./message.struct\";\n/** f */\nexport default function f() { return `x` }\n",
    )]);
    let text = "cannot find struct `./message.struct`; add a `message.struct.rein` file that holds `export default interface Message`";
    assert!(has(&project.check()["f"], Severity::Error, text), "{:?}", project.check()["f"]);
}

#[test]
fn two_callees_with_one_target_name_each_other_and_get_no_move() {
    let project = project_of(&[
        ("main", "import { a } from \"./a\";\n\n/** m */\n@timeout(0)\nexport default function main() { return a }\n"),
        ("a", &branch("a", "@./x/leaf", "@./y/leaf")),
        ("x/leaf", "/** l */\nexport default function leaf() { return `x` }\n"),
        ("y/leaf", "/** l */\nexport default function leaf() { return `y` }\n"),
    ]);
    let diags = project.check();
    let clash = "`x/leaf` is only called by `a`, but `a/leaf.rein` is also the place for `y/leaf`; rename one of them";
    assert!(has(&diags["x/leaf"], Severity::Warning, clash), "{:?}", diags["x/leaf"]);
    assert!(has(&diags["y/leaf"], Severity::Warning, "is also the place for `x/leaf`"), "{:?}", diags["y/leaf"]);
    for name in ["x/leaf", "y/leaf"] {
        assert!(!has(&diags[name], Severity::Warning, "folders show the process"), "{name}: {:?}", diags[name]);
        assert_eq!(project.nest_target(name), None, "{name}");
    }
}

#[test]
fn a_target_path_that_another_file_has_gives_no_warning() {
    // `x/leaf` belongs at `a/leaf`, but `a/leaf` is another function, so `x/leaf` cannot move there.
    let taken = project_of(&[
        ("main", "import { a } from \"./a\";\n\n/** m */\n@timeout(0)\nexport default function main() { return a }\n"),
        ("a", &branch("a", "@./x/leaf", "@./a/leaf")),
        ("a/leaf", "import { leaf as yLeaf } from \"../y/leaf\";\n\n/** l */\nexport default function leaf() { return yLeaf }\n"),
        ("x/leaf", "/** l */\nexport default function leaf() { return `x` }\n"),
        ("y/leaf", "/** l */\nexport default function leaf() { return `y` }\n"),
    ]);
    let diags = taken.check();
    assert!(!has(&diags["x/leaf"], Severity::Warning, "only called by"), "{:?}", diags["x/leaf"]);
    assert_eq!(taken.nest_target("x/leaf"), None);
    assert_eq!(taken.nest_target("y/leaf").as_deref(), Some("a/leaf/leaf"));
}

#[test]
fn a_caller_inside_the_function_folder_gives_no_nesting_warning() {
    // `x` has one caller, `x/y`, which sits in `x/`. Moving `x` to `x/y/x` would move `x/y` along, so the
    // warning would come back one level deeper each time.
    let project = project_of(&[
        ("main", "import { y } from \"./x/y\";\n\n/** m */\n@timeout(0)\nexport default function main() { return y }\n"),
        ("x/y", "import { x } from \"../x\";\n\n/** y */\nexport default function y() { return x }\n"),
        ("x", "/** x */\nexport default function x() { return `x` }\n"),
    ]);
    let diags = project.check();
    assert!(!has(&diags["x"], Severity::Warning, "only called by"), "{:?}", diags["x"]);
    assert_eq!(project.nest_target("x"), None);
}

#[test]
fn a_function_whose_folder_holds_the_entry_gives_no_nesting_warning() {
    // `app` belongs at `y/app`, but moving its folder would move the entry `app/start` and leave `rein.json`
    // naming a file that is gone.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rein-core-entry-folder-{}-{nanos}", std::process::id()));
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    write("rein.json", r#"{"entry": "app/start.rein"}"#);
    write("app/start.rein", "import { y } from \"../y\";\n\n/** s */\nexport default function start() { return y }\n");
    write("y.rein", "import { app } from \"./app\";\n\n/** y */\nexport default function y() { return app }\n");
    write("app.rein", "/** a */\nexport default function app() { return `a` }\n");
    let project = Project::load(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(project.entry(), "app/start");
    assert!(!has(&project.check()["app"], Severity::Warning, "only called by"), "{:?}", project.check()["app"]);
    assert_eq!(project.nest_target("app"), None);
}

#[test]
fn a_path_the_loader_skips_is_never_a_nesting_target() {
    assert!(loadable_path("merge/fix"));
    assert!(loadable_path("main"));
    for path in ["target/pick", "node_modules/pick", ".hidden/pick", "a/target/b", "foo/main"] {
        assert!(!loadable_path(path), "{path}");
    }
    // `pick` belongs in `target/`, a folder the loader skips, so it would drop out of the project.
    let project = project_of(&[
        ("main", "import { target } from \"./target\";\n\n/** m */\n@timeout(0)\nexport default function main() { return target }\n"),
        ("target", "import { pick } from \"./pick\";\n\n/** t */\nexport default function target() { return pick }\n"),
        ("pick", "/** p */\nexport default function pick() { return `p` }\n"),
    ]);
    assert!(!has(&project.check()["pick"], Severity::Warning, "only called by"), "{:?}", project.check()["pick"]);
    assert_eq!(project.nest_target("pick"), None);
}

#[test]
fn a_folder_with_its_own_main_is_never_a_nesting_target() {
    // `pick` belongs in `x/`, but `x/main.rein` makes `x/` another flow that the loader skips.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rein-core-nested-flow-{}-{nanos}", std::process::id()));
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    write("main.rein", "import { x } from \"./x\";\n\n/** m */\n@timeout(0)\nexport default function main() { return x }\n");
    write("x.rein", "import { pick } from \"./pick\";\n\n/** x */\nexport default function x() { return pick }\n");
    write("pick.rein", "/** p */\nexport default function pick() { return `p` }\n");
    write("x/main.rein", "/** n */\n@timeout(0)\nexport default function main() { return `n` }\n");
    let project = Project::load(&root).unwrap();
    assert!(project.loads("pick") && !project.loads("x/pick") && project.loads("y/pick"));
    let (diags, target) = (project.check(), project.nest_target("pick"));
    fs::remove_dir_all(&root).unwrap();
    assert!(!has(&diags["pick"], Severity::Warning, "only called by"), "{:?}", diags["pick"]);
    assert_eq!(target, None);
}

#[test]
fn the_root_main_never_gets_a_nesting_warning() {
    // With the entry `start`, `main` is a plain function called only by `foo`. It still stays at the root: the
    // project needs it, and `foo/main.rein` would make `foo/` another flow.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rein-core-root-main-{}-{nanos}", std::process::id()));
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    write("rein.json", r#"{"entry": "start.rein"}"#);
    write("start.rein", "import { foo } from \"./foo\";\n\n/** s */\nexport default function start() { return foo }\n");
    write("foo.rein", "import { main } from \"./main\";\n\n/** f */\nexport default function foo() { return main }\n");
    write("main.rein", "/** m */\n@timeout(0)\nexport default function main() { return `m` }\n");
    let project = Project::load(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(!has(&project.check()["main"], Severity::Warning, "only called by"), "{:?}", project.check()["main"]);
    assert_eq!(project.nest_target("main"), None);
}

#[test]
fn unreachable_functions_get_no_nesting_warning() {
    // `u` and `v` only call each other. Each has one caller, but neither is reachable from main.
    let project = project_of(&[
        ("u", "import { v } from \"./v\";\n\n/** u */\nexport default function u() { return v }\n"),
        ("v", "import { u } from \"./u\";\n\n/** v */\nexport default function v() { return u }\n"),
    ]);
    let diags = project.check();
    for name in ["u", "v"] {
        assert!(has(&diags[name], Severity::Warning, "is not reachable from main"), "{name}: {:?}", diags[name]);
        assert!(!has(&diags[name], Severity::Warning, "only called by"), "{name}: {:?}", diags[name]);
        assert_eq!(project.nest_target(name), None, "{name}");
    }
}

#[test]
fn unknown_reachability_gives_no_nesting_warning() {
    // `u` and `v` only call each other. Reachability from main is unknown when main has a syntax error, and
    // also when main is missing. Neither case may tell `u` and `v` to move into each other's folder.
    let broken = project_of(&[
        ("main", "import { u } from \"./u\";\n\n/** m */\n@timeout(0)\nexport default function main() { return u"),
        ("u", "import { v } from \"./v\";\n\n/** u */\nexport default function u() { return v }\n"),
        ("v", "import { u } from \"./u\";\n\n/** v */\nexport default function v() { return u }\n"),
    ]);
    let root = PathBuf::from("/proj");
    let missing = Project::from_sources(
        root.clone(),
        vec![
            (root.join("u.rein"), "import { v } from \"./v\";\n\n/** u */\nexport default function u() { return v }\n".to_string()),
            (root.join("v.rein"), "import { u } from \"./u\";\n\n/** v */\nexport default function v() { return u }\n".to_string()),
        ],
    );
    for project in [&broken, &missing] {
        let diags = project.check();
        for name in ["u", "v"] {
            assert!(!has(&diags[name], Severity::Warning, "only called by"), "{name}: {:?}", diags[name]);
            assert_eq!(project.nest_target(name), None, "{name}");
        }
    }
}

#[test]
fn reachability_starts_at_the_entry_from_the_manifest() {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rein-core-entry-{}-{nanos}", std::process::id()));
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    write("rein.json", r#"{"entry": "flow.rein"}"#);
    write("main.rein", "/** m */\n@timeout(0)\nexport default function main() { return `m` }\n");
    write("flow.rein", "import { step } from \"./step\";\n\n/** f */\n@timeout(0)\nexport default function flow() { return step }\n");
    write("step.rein", "/** s */\nexport default function step() { return `s` }\n");
    let project = Project::load(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    let diags = project.check();
    // `step` is reached from `flow`, the entry, and only `flow` calls it, so it stays at the root.
    assert!(diags["step"].is_empty(), "{:?}", diags["step"]);
    // `flow` has a deprecated `@./step`; the deprecation is not what this test checks.
    let flow: Vec<_> = diags["flow"].iter().filter(|d| !d.is_deprecated()).collect();
    assert!(flow.is_empty(), "{:?}", flow);
    assert!(has(&diags["main"], Severity::Warning, "`main` is not reachable from flow"), "{:?}", diags["main"]);
}

#[test]
fn program_hand_off_passes_every_parameter() {
    let warnings = |p: &Project| -> Vec<String> {
        let all = &p.check()["main"];
        all.iter().filter(|d| d.severity == Severity::Warning && !d.is_deprecated()).map(|d| d.message.clone()).collect()
    };
    let partial = crate::program_fixture::with_program("return @pr-handling/main(pr=pr);");
    assert_eq!(
        warnings(&partial),
        [
            "missing argument `draft` in call to `@pr-handling/main`; write `draft=value`",
            "missing argument `task` in call to `@pr-handling/main`; write `task=value`",
        ]
    );
    let main = "/** Handler. */\n@timeout(0)\nexport default async function main(\n  /** The PR link. */\n  pr: string,\n) {\n  /** Draft? */\n  const draft: boolean = await request(`Read the PR.`);\n  /** Task? */\n  const task: \"review\" | \"merge\" = await request(`Pick a task.`);\n  return @pr-handling/main(pr=pr, draft=draft, task=task);\n}\n";
    let full = crate::program_fixture::with_main(main.to_string());
    // The `@pr-handling/main` deprecation is not what this test checks.
    let rest: Vec<_> = full.check()["main"].iter().filter(|d| !d.is_deprecated()).cloned().collect();
    assert!(rest.is_empty(), "{:?}", rest);
}

#[test]
fn schema_path_without_dot_slash_names_the_written_path_in_the_error() {
    // The parser rejects a bare path before a project binds it, so this checks `load_schema` directly.
    let err = load_schema(Path::new("/proj"), "main", "ticket.schema")
        .err()
        .expect("a path without `./` does not load");
    assert_eq!(err.to_string(), "a file path is relative: write `import { name } from \"./ticket.schema\"`");
}

#[test]
fn callee_with_a_parse_error_reports_that_error_not_its_arity() {
    let root = PathBuf::from("/proj");
    let project = Project::from_sources(
        root.clone(),
        vec![
            (root.join("main.rein"), "import { other } from \"./other\";\n\n/** m */\n@timeout(0)\nexport default function main() { return other(\"a\") }\n".to_string()),
            (root.join("other.rein"), "/** d */\nexport default function other() { return `x`\n".to_string()),
        ],
    );
    let diags = project.check();
    assert!(!has(&diags["main"], Severity::Error, "takes no arguments"), "{:?}", diags["main"]);
    assert!(diags["main"].iter().any(|d| d.severity == Severity::Error), "{:?}", diags["main"]);
}

/// `main` takes the answer of `ask`, which can be `a`, `b` or `c`. `handles` is the caller's `if` or `switch`.
fn answer_union_project(handles: &str) -> crate::project::Project {
    crate::project_fixture::project(&[
        ("main.rein", &format!("import {{ ask }} from \"./ask\";\n\n/** Entry. */\n@timeout(0)\nexport default async function main() {{\n  /** Which? */\n  const pick: \"a\" | \"b\" | \"c\" = await ask;\n{handles}\n}}\n")),
        ("ask.rein", "/** Ask. */\nexport default async function ask() {\n  /** Which? */\n  const state: \"a\" | \"b\" | \"c\" = await request(`Pick one.`);\n  switch (state) {\n    case \"a\":\n      return `A.`;\n    case \"b\":\n      return `B.`;\n    case \"c\":\n      return `C.`;\n  }\n}\n"),
    ])
}

#[test]
fn an_answer_union_member_no_branch_names_is_a_warning() {
    let if_only = "  if (pick === \"a\") {\n    return `Got a.`;\n  }\n  return `Other.`;";
    let diags = answer_union_project(if_only).check().remove("main").unwrap();
    assert!(has(&diags, Severity::Warning, "`pick` can be `c`, which `@./ask` answers; no `switch` or `if` on `pick` names it"), "{diags:?}");
    // `b` falls through to `Other.` without a name of its own, so it warns too.
    assert!(has(&diags, Severity::Warning, "`pick` can be `b`, which `@./ask` answers"), "{diags:?}");
    assert!(!has(&diags, Severity::Warning, "can be `a`"), "{diags:?}");
    assert!(!has(&diags, Severity::Error, "can be"), "{diags:?}");

    let switch = "  switch (pick) {\n    case \"a\":\n      return `A.`;\n    case \"b\":\n      return `B.`;\n    case \"c\":\n      return `C.`;\n  }";
    let diags = answer_union_project(switch).check().remove("main").unwrap();
    assert!(!has(&diags, Severity::Warning, "can be"), "{diags:?}");
}

#[test]
fn an_answer_the_callee_maps_to_another_word_is_no_warning() {
    // `ask` maps `current` itself and `conflicts` through a hand-off. `odd` ends with a text the caller does not list.
    let diags = crate::project_fixture::project(&[
        ("main.rein", "import { ask } from \"./ask\";\n\n/** Entry. */\n@timeout(0)\nexport default async function main() {\n  /** Which? */\n  const pick: \"updated\" | \"failed\" = await ask;\n  switch (pick) {\n    case \"updated\":\n      return `Updated.`;\n    case \"failed\":\n      return `Failed.`;\n  }\n}\n"),
        ("ask.rein", "import { resolve } from \"./resolve\";\n\n/** Ask. */\nexport default async function ask() {\n  /** Which? */\n  const state: \"updated\" | \"current\" | \"conflicts\" | \"odd\" | \"same\" = await request(`Pick one.`);\n  switch (state) {\n    case \"updated\":\n    case \"current\":\n      return `updated`;\n    case \"conflicts\":\n      return resolve;\n    case \"odd\":\n      return `Something odd.`;\n    case \"same\":\n      return `same`;\n  }\n}\n"),
        ("resolve.rein", "/** Resolve. */\nexport default async function resolve() {\n  /** Done? */\n  const done: boolean = await request(`Resolve it.`);\n\n  if (done) {\n    return `updated`;\n  }\n\n  return `failed`;\n}\n"),
    ])
    .check()
    .remove("main")
    .unwrap();
    for mapped in ["current", "conflicts"] {
        assert!(!has(&diags, Severity::Warning, &format!("can be `{mapped}`")), "{diags:?}");
    }
    for reaches in ["odd", "same"] {
        assert!(has(&diags, Severity::Warning, &format!("`pick` can be `{reaches}`, which `@./ask` answers")), "{diags:?}");
    }
}

#[test]
fn a_mapped_word_no_branch_names_is_a_warning() {
    // `ask` maps `conflicts` to `failed`, and `main` names only `updated`. `skip` has no case, so no end is known.
    let diags = crate::project_fixture::project(&[
        ("main.rein", "import { ask } from \"./ask\";\n\n/** Entry. */\n@timeout(0)\nexport default async function main() {\n  /** Which? */\n  const pick: \"updated\" | \"failed\" = await ask;\n\n  if (pick === \"updated\") {\n    return `Updated.`;\n  }\n\n  return `Other.`;\n}\n"),
        ("ask.rein", "/** Ask. */\nexport default async function ask() {\n  /** Which? */\n  const state: \"updated\" | \"conflicts\" | \"skip\" = await request(`Pick one.`);\n  switch (state) {\n    case \"updated\":\n      return `updated`;\n    case \"conflicts\":\n      return `failed`;\n  }\n}\n"),
    ])
    .check()
    .remove("main")
    .unwrap();
    assert!(!has(&diags, Severity::Warning, "can be `conflicts`"), "{diags:?}");
    for reaches in ["failed", "skip"] {
        assert!(has(&diags, Severity::Warning, &format!("`pick` can be `{reaches}`, which `@./ask` answers")), "{diags:?}");
    }
}

/// `main` calls `pick` with `phase`, which picks `one` or `two`. Each has its own answer union, and `main` handles
/// `p` and `q` of its own union. `one` also answers `t`, and `two` also answers `s`.
fn phase_project(phase: &str) -> crate::project::Project {
    crate::project_fixture::project(&[
        ("main.rein", &format!("import {{ pick }} from \"./pick\";\n\n/** Entry. */\n@timeout(0)\nexport default async function main() {{\n  /** Which? */\n  const got: \"p\" | \"q\" = await pick(phase=\"{phase}\");\n  switch (got) {{\n    case \"p\":\n      return `P.`;\n    case \"q\":\n      return `Q.`;\n  }}\n}}\n")),
        ("pick.rein", "import { one } from \"./one\";\nimport { two } from \"./two\";\n\ninterface Input {\n  /** Which phase? */\n  phase: \"one\" | \"two\";\n}\n\n/** Pick a phase. */\nexport default function pick({ phase }: Input) {\n  switch (phase) {\n    case \"one\":\n      return one;\n    case \"two\":\n      return two;\n  }\n}\n"),
        ("one.rein", "/** One. */\nexport default async function one() {\n  /** Which? */\n  const state: \"p\" | \"q\" | \"t\" = await request(`Pick one.`);\n  switch (state) {\n    case \"p\":\n      return `P.`;\n    case \"q\":\n      return `Q.`;\n    case \"t\":\n      return `T.`;\n  }\n}\n"),
        ("two.rein", "/** Two. */\nexport default async function two() {\n  /** Which? */\n  const state: \"p\" | \"s\" = await request(`Pick two.`);\n  switch (state) {\n    case \"p\":\n      return `P.`;\n    case \"s\":\n      return `S.`;\n  }\n}\n"),
    ])
}

#[test]
fn a_dispatched_call_warns_only_for_its_own_phase() {
    let one = phase_project("one").check().remove("main").unwrap();
    assert!(has(&one, Severity::Warning, "`got` can be `t`, which `@./pick` answers"), "{one:?}");
    assert!(!has(&one, Severity::Warning, "can be `s`"), "{one:?}");

    let two = phase_project("two").check().remove("main").unwrap();
    assert!(has(&two, Severity::Warning, "`got` can be `s`, which `@./pick` answers"), "{two:?}");
    assert!(!has(&two, Severity::Warning, "can be `t`"), "{two:?}");
}

fn main_only(src: &str) -> Vec<Diagnostic> {
    let project = Project::from_sources(PathBuf::from("/p"), vec![(PathBuf::from("/p/main.rein"), src.to_string())]);
    project.check().remove("main").unwrap()
}

#[test]
fn main_without_timeout_is_an_error_and_timeout_zero_is_not() {
    let plain = main_only("/** Hi. */\nexport default function main() {\n  return `hi`;\n}\n");
    assert!(has(&plain, Severity::Error, "`main` has no `@timeout`"), "{plain:?}");
    let zero = main_only("/** Hi. */\n@timeout(0)\nexport default function main() {\n  return `hi`;\n}\n");
    assert!(!has(&zero, Severity::Error, "`main` has no `@timeout`"), "{zero:?}");
}

#[test]
fn a_bad_timeout_is_an_error() {
    let bad = main_only("/** Hi. */\n@timeout(\"10x\")\nexport default function main() {\n  return `hi`;\n}\n");
    assert!(has(&bad, Severity::Error, "Units: s, m (or min), h, d, w"), "{bad:?}");
}

/// `copier` answers with the `Note` struct of `owner`, whose `findings` field takes its type from `types`. Returns
/// the schema that field loads in the copier's answer, or the error it holds.
fn chain_binds(copier: &str, owner: &str, types: &str) -> Result<(), String> {
    let home = std::env::temp_dir().join(format!("rein-core-chain-{copier}-{owner}-{types}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let entry = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    write(&format!("{types}/main.rein"), entry);
    write(&format!("{types}/findings.schema.json"), r#"{"title": "Findings", "type": "string", "pattern": "^\\[.*\\]$"}"#);
    write(&format!("{owner}/main.rein"), entry);
    write(
        &format!("{owner}/note.struct.rein"),
        &format!("import {{ Findings }} from \"{types}/findings.schema\";\n\n/** A note. */\nexport default interface Note {{\n  /** One line. */\n  summary: string;\n  /** The findings. */\n  findings: Findings;\n}}\n"),
    );
    write(
        &format!("{copier}/main.rein"),
        &format!("import {{ Note }} from \"{owner}/note.struct\";\n\n/** Ask for a note. */\n@timeout(0)\nexport default async function main() {{\n  /** The note. */\n  const n: Note = await request(`Write a note.`);\n  return `Post ${{n.summary}}.`;\n}}\n"),
    );
    write(&format!("{copier}/tag.schema.json"), r#"{"title": "Tag", "type": "string"}"#);
    write(
        "root/main.rein",
        &format!("import {{ Tag }} from \"{copier}/tag.schema\";\n\n/** Start. */\n@timeout(0)\nexport default function main(\n  /** A tag. */\n  tag: Tag,\n) {{\n  return `Tag ${{tag}}.`;\n}}\n"),
    );
    let mut p = Project::load(&home.join("root")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    let asker = &p.linked(copier).expect("the copier is linked").project;
    let note = asker.files["main"].function.answer_struct("n").expect("n has a struct").as_ref().expect("Note binds");
    let findings = note.fields.iter().find(|f| f.name.value == "findings").unwrap();
    let InputType::Format(FormatType::Schema(r)) = &findings.ty else { panic!("findings is a schema field") };
    let loaded = r.loaded.clone().expect("findings has a schema");
    loaded.map(|_| ())
}

#[test]
fn a_struct_copied_through_three_programs_binds_whatever_the_name_order() {
    for (copier, owner, types) in [
        ("aa-asker", "zz-notes", "mm-types"),
        ("zz-asker", "aa-notes", "mm-types"),
        ("mm-asker", "aa-notes", "zz-types"),
        ("aa-asker", "mm-notes", "zz-types"),
        ("zz-asker", "mm-notes", "aa-types"),
        ("mm-asker", "zz-notes", "aa-types"),
    ] {
        let loaded = chain_binds(copier, owner, types);
        assert!(loaded.is_ok(), "{copier} copies {owner}'s Note, typed by {types}: {loaded:?}");
    }
}

#[test]
fn a_schema_that_many_copied_struct_references_share_loads_once() {
    const COPIES: usize = 100;
    let home = std::env::temp_dir().join(format!("rein-core-shared-schema-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let entry = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    write("types/main.rein", entry);
    write("types/findings.schema.json", r#"{"title": "Findings", "type": "string"}"#);
    write("owner/main.rein", entry);
    write(
        "owner/note.struct.rein",
        "import { Findings } from \"types/findings.schema\";\n\n/** A note. */\nexport default interface Note {\n  /** The findings. */\n  findings: Findings;\n}\n",
    );
    let answers: String = (0..COPIES)
        .map(|i| format!("  /** A note. */\n  const n{i}: Note = await request(`Write a note.`);\n"))
        .collect();
    write(
        "copier/main.rein",
        &format!("import {{ Note }} from \"owner/note.struct\";\n\n/** Ask for notes. */\n@timeout(0)\nexport default async function main() {{\n{answers}  return `Done.`;\n}}\n"),
    );
    write("copier/tag.schema.json", r#"{"title": "Tag", "type": "string"}"#);
    write(
        "root/main.rein",
        "import { Tag } from \"copier/tag.schema\";\n\n/** Start. */\n@timeout(0)\nexport default function main(\n  /** A tag. */\n  tag: Tag,\n) {\n  return `Tag ${tag}.`;\n}\n",
    );
    let mut p = Project::load(&home.join("root")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    let asker = &p.linked("copier").expect("the copier is linked").project;
    let loaded: Vec<Arc<UserSchema>> = (0..COPIES)
        .map(|i| {
            let note = asker.files["main"].function.answer_struct(&format!("n{i}")).expect("n has a struct").as_ref();
            let note = note.expect("Note binds");
            let findings = note.fields.iter().find(|f| f.name.value == "findings").unwrap();
            let InputType::Format(FormatType::Schema(r)) = &findings.ty else { panic!("findings is a schema field") };
            r.loaded.clone().expect("findings has a schema").expect("findings loads")
        })
        .collect();
    assert!(loaded.iter().all(|s| Arc::ptr_eq(s, &loaded[0])), "each copy must share the one load of the schema");
}

/// The errors of the struct parameters and struct answers of every function of `p` that say `cannot find program`.
fn cannot_find_program_struct_errors(p: &Project) -> Vec<String> {
    let mut out = Vec::new();
    for sf in p.files.values() {
        let f = &sf.function;
        out.extend(f.input_struct.iter().filter_map(|s| s.as_ref().err().cloned()));
        out.extend(f.answer_structs.values().filter_map(|s| s.as_ref().err().cloned()));
    }
    out.retain(|e| e.contains("cannot find program"));
    out
}

#[test]
fn a_linked_programs_struct_of_a_third_program_never_reports_cannot_find_program() {
    let home = std::env::temp_dir().join(format!("rein-core-third-program-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let entry = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    write("owner/main.rein", entry);
    write("owner/note.struct.rein", "/** A note. */\nexport default interface Note {\n  /** One line. */\n  summary: string;\n}\n");
    write(
        "copier/main.rein",
        "import { Note } from \"owner/note.struct\";\n\n/** Handle a note. */\n@timeout(0)\nexport default async function main(\n  { summary }: @owner/note,\n) {\n  /** The reply. */\n  const reply: @owner/note = await request(`Write a note.`);\n  return `Post ${summary} ${reply.summary}.`;\n}\n",
    );
    write("copier/tag.schema.json", r#"{"title": "Tag", "type": "string"}"#);
    write(
        "root/main.rein",
        "import { Tag } from \"copier/tag.schema\";\n\n/** Start. */\n@timeout(0)\nexport default function main(\n  /** A tag. */\n  tag: Tag,\n) {\n  return `Tag ${tag}.`;\n}\n",
    );
    let mut p = Project::load(&home.join("root")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    let mut after_link = cannot_find_program_struct_errors(&p);
    for linked in p.programs.values().flatten() {
        after_link.extend(cannot_find_program_struct_errors(&linked.project));
    }
    let alone = Project::load(&home.join("copier")).unwrap();
    let alone_errors = cannot_find_program_struct_errors(&alone);
    assert!(after_link.is_empty(), "after the link: {after_link:?}");
    assert!(alone_errors.is_empty(), "the linked program alone: {alone_errors:?}");
}

#[test]
fn a_type_path_from_a_linked_program_checks_that_programs_dependencies() {
    let home = std::env::temp_dir().join(format!("rein-core-holder-deps-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let entry = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    write("root/package.json", r#"{"name": "root", "dependencies": {"prog": "1", "owner": "1"}}"#);
    write(
        "root/main.rein",
        "import { Tag } from \"prog/tag.schema\";\n\n/** Start. */\n@timeout(0)\nexport default function main(\n  /** A tag. */\n  tag: Tag,\n) {\n  return `Tag ${tag}.`;\n}\n",
    );
    write("prog/package.json", r#"{"name": "prog", "dependencies": {}}"#);
    write("prog/main.rein", entry);
    write("prog/tag.schema.json", r#"{"title": "Tag", "type": "string"}"#);
    write("owner/main.rein", entry);
    write("owner/note.struct.rein", "/** A note. */\nexport default interface Note {\n  /** One line. */\n  summary: string;\n}\n");
    let mut p = Project::load(&home.join("root")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    let from_prog = p.struct_for("@prog/main", "owner/note").map(|(file, _)| file);
    let from_ghost = p.struct_for("@ghost/main", "owner/note").map(|(file, _)| file);
    assert!(from_prog.as_ref().is_err_and(|e| e.contains("program `owner` is not a dependency of `prog`")), "{from_prog:?}");
    assert!(from_ghost.as_ref().is_err_and(|e| e.contains("cannot find program `ghost`; run `rein list` to list programs")), "{from_ghost:?}");
}

#[test]
fn an_unlinked_struct_of_another_program_is_reported_once() {
    let project = project_of(&[(
        "f",
        "import { Note } from \"owner/note.struct\";\n\n/** f */\nexport default function f({ summary }: Note) { return `x` }\n",
    )]);
    let reported: Vec<String> = project.check()["f"].iter().map(|d| d.message.clone()).filter(|m| m.contains("cannot find program")).collect();
    assert_eq!(reported.len(), 1, "{reported:?}");
}

#[test]
fn a_struct_of_another_program_in_an_unlinked_project_is_an_error_naming_it() {
    let project = project_of(&[("f", "/** f */\nexport default function f({ x }: @owner/note) { return `x` }\n")]);
    assert!(has(&project.check()["f"], Severity::Error, "cannot find program `owner`; run `rein list` to list programs"));
}

#[test]
fn every_lookup_of_a_program_gives_the_same_error() {
    let mut project = crate::program_fixture::with_program("return `x`;");
    let denied = ImportTypeError::LinkFailed { program: "pr-handling".into(), reason: "denied".into() };
    project.programs.insert("pr-handling".into(), Err(denied));
    for program in ["pr-handling", "ghost"] {
        let hand_off = project.binding_for("main", program).err();
        let holder = project.program_struct(&format!("@{program}/main"), program, "x").err().map(|e| e.to_string());
        let owner = project.program_struct("main", program, "x").err().map(|e| e.to_string());
        assert!(hand_off.is_some(), "{program} gives an error");
        assert_eq!(hand_off, holder, "{program} as a hand-off and from a linked program");
        assert_eq!(holder, owner, "{program} from a linked program and as a type import");
    }
    let failed = project.binding_for("main", "pr-handling").err();
    assert_eq!(failed.as_deref(), Some("program `pr-handling`: denied"));
}

#[test]
fn only_a_valid_type_path_links_its_program_across_a_hundred_imports() {
    const IMPORTS: usize = 100;
    let mut source: String = (0..IMPORTS).map(|i| format!("import {{ F{i} }} from \"review-handler/finding{i}.schema\";\n")).collect();
    source.extend((0..IMPORTS).map(|i| format!("import {{ G{i} }} from \"other/note{i}.schema\";\n")));
    let mut project = project_of(&[("main", &format!("{source}\n/** f */\nexport default function f() {{ return `x` }}\n"))]);
    // The parser refuses a function path in an import, so the state that `program_names` must refuse is set after the parse.
    for import in project.files.values_mut().flat_map(|sf| sf.function.imports.iter_mut()) {
        if import.path.value.starts_with("other/") {
            import.path.value = import.path.value.replace(".schema", "/ci/fix");
        }
    }
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&asked);
    let find = move |name: &str| {
        seen.borrow_mut().push(name.to_string());
        Err(format!("no program `{name}`"))
    };
    project.link_programs_with(&find, &[]);
    assert_eq!(*asked.borrow(), vec!["review-handler".to_string()], "only a type path names a program to link");
}

#[test]
fn a_struct_copy_in_a_file_without_the_schema_import_gets_the_linked_schema() {
    let home = std::env::temp_dir().join(format!("rein-core-copy-after-link-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let entry = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    write("types/main.rein", entry);
    write("types/findings.schema.json", r#"{"title": "Findings", "type": "string", "pattern": "^\\[.*\\]$"}"#);
    write(
        "app/note.struct.rein",
        "import { Findings } from \"types/findings.schema\";\n\n/** A note. */\nexport default interface Note {\n  /** The findings. */\n  findings: Findings;\n}\n",
    );
    write(
        "app/other.rein",
        "/** Use a note. */\n@timeout(0)\nexport default function other(\n  { findings }: @./note,\n) {\n  return `Use ${findings}.`;\n}\n",
    );
    write("app/main.rein", entry);
    let mut p = Project::load(&home.join("app")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    let errors: Vec<String> = p.check()["other"].iter().filter(|d| d.severity == Severity::Error).map(|d| d.message.clone()).collect();
    let input = p.files["other"].function.inputs.iter().find(|i| i.name.value == "findings").expect("findings is an input");
    let InputType::Format(FormatType::Schema(r)) = &input.ty else { panic!("findings is a schema field") };
    let schema = r.loaded.clone().expect("findings has a schema");
    assert!(errors.is_empty(), "{errors:?}");
    let schema = schema.expect("findings loads from types");
    assert!(schema.check("findings", "[x]").is_ok());
    assert!(schema.check("findings", "x").is_err());
}

#[test]
fn a_broken_local_import_of_a_linked_program_is_an_error_with_its_cause() {
    let target = "import { gone } from \"./gone\";\n\n/** Handle a PR. */\n@timeout(0)\nexport default function main() {\n  return gone;\n}\n";
    let main = "import { main as handle } from \"pr-handling\";\n\n/** Start. */\n@timeout(0)\nexport default function main() {\n  return handle;\n}\n";
    let diags = crate::program_fixture::with_target(main.into(), target.into()).check();
    let text = "program `pr-handling` has an error in `@pr-handling/main`: cannot find function `@./gone`; fix it in that program, or install a version of `pr-handling` that has the fix";
    assert!(has(&diags["main"], Severity::Error, text), "{:?}", diags["main"]);
}

#[test]
fn a_program_struct_file_without_an_export_is_in_program_and_a_missing_one_is_missing_type() {
    let home = std::env::temp_dir().join(format!("rein-core-struct-errors-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let entry = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    write("owner/main.rein", entry);
    write("owner/note.struct.rein", "/** A note. */\ninterface Note {\n  /** One line. */\n  summary: string;\n}\n");
    write("root/main.rein", "import { Note } from \"owner/note.struct\";\n\n/** Start. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n");
    let mut p = Project::load(&home.join("root")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    let in_program = p.program_struct("main", "owner", "note").err().map(|e| e.to_string());
    let missing = p.program_struct("main", "owner", "gone").err().map(|e| e.to_string());
    assert!(in_program.as_deref().is_some_and(|e| e.starts_with("program `owner`: `note.struct.rein` has no `export default interface`; write ")), "{in_program:?}");
    assert!(missing.as_deref().is_some_and(|e| e.starts_with("program `owner` has no type `owner/gone.struct`;")), "{missing:?}");
}

/// Writes `files`, each a path under a new temp folder with its text. Then it loads the project `app` there and links
/// the programs that it names. The folder is removed when the returned guard drops.
fn linked_app(tag: &str, files: &[(&str, &str)]) -> (Project, TempFolder) {
    let home = std::env::temp_dir().join(format!("rein-core-walk-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let folder = TempFolder(home.clone());
    for (rel, text) in files {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let mut p = Project::load(&home.join("app")).unwrap();
    let programs = home;
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    (p, folder)
}

/// The error messages of the `main` of the app `p`.
fn app_errors(p: &Project) -> Vec<String> {
    p.check()["main"].iter().filter(|d| d.severity == Severity::Error).map(|d| d.message.clone()).collect()
}

/// The `main` of an app that hands off to the program `program`.
fn app_calling(program: &str) -> String {
    format!(
        "import {{ main as handle }} from \"{program}\";\n\n/** Start. */\n@timeout(0)\nexport default function main() {{\n  return handle;\n}}\n"
    )
}

#[test]
fn a_linked_program_reports_each_fault_in_a_reached_file_once() {
    let app = app_calling("checks");
    let files = [
        ("app/main.rein", app.as_str()),
        ("checks/main.rein", "import { a } from \"./a\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return a;\n}\n"),
        ("checks/a.rein", "import { Gone } from \"./missing.struct\";\nimport { b } from \"./b\";\n\n/** A. */\nexport default function a({ x }: Gone) {\n  return b;\n}\n"),
        ("checks/b.rein", "import { Broken } from \"./broken.struct\";\nimport { c } from \"./c\";\n\n/** B. */\nexport default function b({ x }: Broken) {\n  return c;\n}\n"),
        ("checks/broken.struct.rein", "/** A message. */\nexport default interface Broken {\n  x string;\n}\n"),
        ("checks/c.rein", "import { Wrong } from \"./wrong.struct\";\nimport { d } from \"./d\";\n\n/** C. */\nexport default function c({ x }: Wrong) {\n  return d;\n}\n"),
        ("checks/wrong.struct.rein", "/** A message. */\nexport default interface Message {\n  /** The text. */\n  x: string;\n}\n"),
        ("checks/d.rein", "import { Findings } from \"./findings.schema\";\nimport { e } from \"./e\";\n\n/** D. */\nexport default function d(\n  /** Findings? */\n  findings: Findings,\n) {\n  return e;\n}\n"),
        ("checks/e.rein", "import { gone } from \"./gone\";\nimport { bad } from \"./bad\";\n\n/** E. */\nexport default function e(\n  /** Which? */\n  which: \"gone\" | \"bad\",\n) {\n  switch (which) {\n    case \"gone\": return gone;\n    case \"bad\": return bad;\n}\n}\n"),
        ("checks/bad.rein", "/** Bad. */\nexport default function bad() {\n  return `x`;\n"),
    ];
    let (p, _folder) = linked_app("faults", &files);
    let errors = app_errors(&p);
    let parts = [
        "`@checks/a`: cannot find struct `./missing.struct`; add a `missing.struct.rein` file",
        "`@checks/b`: `broken.struct.rein` has no valid `export default interface`: expected `:`, found name `string`",
        "`@checks/c`: `./wrong.struct` declares `Message`, not `Wrong`",
        "`@checks/d`: cannot find schema `./findings.schema`",
        "`@checks/e`: cannot find function `@./gone`",
        "`@checks/bad`: ",
    ];
    assert_eq!(errors.len(), parts.len(), "{errors:?}");
    for part in parts {
        assert!(errors.iter().any(|e| e.contains(part)), "{part}: {errors:?}");
    }
}

#[test]
fn a_type_import_of_a_third_program_does_not_blame_the_importer() {
    let app = app_calling("pp");
    let files = [
        ("app/main.rein", app.as_str()),
        ("pp/main.rein", "import { a } from \"./a\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return a;\n}\n"),
        ("pp/a.rein", "import { Msg } from \"third/msg.struct\";\n\n/** A. */\nexport default async function a() {\n  /** Which message? */\n  const m: Msg = await request(`Give the message.`);\n  return `Do ${m.x}.`;\n}\n"),
    ];
    let (p, _folder) = linked_app("third-type", &files);
    let errors = app_errors(&p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("`@pp/a` imports `third/msg.struct`: "), "{errors:?}");
    assert!(!errors[0].contains("fix it in that program"), "{errors:?}");
}

#[test]
fn a_template_entry_with_a_syntax_error_is_an_error() {
    let app = "import { main as handle } from \"pp\";\n\n/** Start. */\n@timeout(0)\nexport default function main() {\n  return handle(x=`hi`);\n}\n";
    let files = [
        ("app/main.rein", app),
        ("pp/main.rein", "/** Greet. */\nexport default function main(\n  /** Who? */\n  x: string,\n) {\n  return `Hello ${x}.`;\n}\ngarbage\n"),
    ];
    let (p, _folder) = linked_app("template-syntax", &files);
    let errors = app_errors(&p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("(in `@pp/main`)"), "{errors:?}");
}

#[test]
fn a_linked_program_reports_each_fault_in_the_structs_it_uses() {
    let app = app_calling("pp");
    let entry = "import { a } from \"./a\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return a;\n}\n";
    let with_msg = "import { Msg } from \"./msg.struct\";\n\n/** A. */\nexport default async function a() {\n  /** Which message? */\n  const m: Msg = await request(`Give the message.`);\n  return `Do ${m.x}.`;\n}\n";
    let with_gone = "/** A. */\nexport default async function a() {\n  /** Which message? */\n  const m: @./gone = await request(`Give the message.`);\n  return `Do ${m.x}.`;\n}\n";
    let with_nope = "/** A. */\nexport default async function a() {\n  /** Which message? */\n  const m: Nope = await request(`Give the message.`);\n  return `Do ${m.x}.`;\n}\n";
    let garbage = "/** A message. */\nexport default interface Msg {\n  /** The text. */\n  x: string;\n}\ngarbage here\n";
    let stray_first = "garbage here\n/** A message. */\nexport default interface Msg {\n  /** The text. */\n  x: string;\n}\n";
    let schema = "import { Findings } from \"./gone.schema\";\n\n/** A message. */\nexport default interface Msg {\n  /** The text. */\n  x: Findings;\n}\n";
    let rows = [
        (with_msg, Some(garbage), "`@pp/msg.struct`: expected end of file, found name `garbage`; a struct file holds one `export default interface`"),
        (with_msg, Some(stray_first), "expected `export default interface`, found name `garbage`"),
        (with_msg, Some(schema), "cannot find schema `./gone.schema`"),
        (with_gone, None, "`@pp/a`: cannot find struct"),
        (with_nope, None, "`@pp/a`: "),
    ];
    for (i, (answer, struct_file, part)) in rows.into_iter().enumerate() {
        let mut files = vec![("app/main.rein", app.as_str()), ("pp/main.rein", entry), ("pp/a.rein", answer)];
        if let Some(text) = struct_file {
            files.push(("pp/msg.struct.rein", text));
        }
        let (p, _folder) = linked_app(&format!("struct-faults-{i}"), &files);
        let errors = app_errors(&p);
        assert_eq!(errors.len(), 1, "row {i}: {errors:?}");
        assert!(errors[0].contains(part), "row {i}: {errors:?}");
    }
}

#[test]
fn three_answers_with_two_missing_program_structs_give_one_error_per_name() {
    let app = app_calling("pp");
    let entry = "import { a } from \"./a\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return a;\n}\n";
    let three_gone = "/** A. */\nexport default async function a() {\n  /** Which message? */\n  const m: @./gone = await request(`Give the message.`);\n  /** Which other message? */\n  const n: @./gone2 = await request(`Give the other message.`);\n  /** Which last message? */\n  const o: @./gone = await request(`Give the last message.`);\n  return `Do ${m.x} and ${n.x} and ${o.x}.`;\n}\n";
    let files = [("app/main.rein", app.as_str()), ("pp/main.rein", entry), ("pp/a.rein", three_gone)];
    let (p, _folder) = linked_app("three-gone", &files);
    let errors = app_errors(&p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors.iter().filter(|e| e.contains("cannot find struct") && e.contains("gone2")).count(), 1, "{errors:?}");
    assert_eq!(errors.iter().filter(|e| e.contains("cannot find struct") && !e.contains("gone2")).count(), 1, "{errors:?}");
}

#[test]
fn a_struct_of_another_program_with_a_broken_import_is_an_error() {
    let app = "import { Msg } from \"third/msg.struct\";\n\n/** Start. */\n@timeout(0)\nexport default async function main() {\n  /** Which message? */\n  const m: Msg = await request(`Give the message.`);\n  return `Do ${m.x}.`;\n}\n";
    let files = [
        ("app/main.rein", app),
        ("third/main.rein", "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n"),
        ("third/msg.struct.rein", "import { Findings } from \"./gone.schema\";\n\n/** A message. */\nexport default interface Msg {\n  /** The text. */\n  x: Findings;\n}\n"),
    ];
    let (p, _folder) = linked_app("third-struct", &files);
    let errors = app_errors(&p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("`@third/msg.struct`"), "{errors:?}");
    assert!(errors[0].contains("cannot find schema `./gone.schema`"), "{errors:?}");
}

#[test]
fn a_valid_linked_program_with_local_and_third_program_types_gives_no_error() {
    let app = app_calling("ok");
    let files = [
        ("app/main.rein", app.as_str()),
        ("ok/main.rein", "import { check } from \"./check\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return check;\n}\n"),
        ("ok/message.struct.rein", "/** A message. */\nexport default interface Message {\n  /** The opening. */\n  opening: string;\n}\n"),
        ("ok/check.rein", "import { Findings } from \"./findings.schema\";\nimport { Message } from \"./message.struct\";\nimport { Note } from \"third/note.struct\";\n\n/** Check. */\nexport default function check(\n  /** Findings? */\n  findings: Findings,\n  { opening }: Message,\n  { summary }: Note,\n) {\n  return `Check ${findings} ${opening} ${summary}.`;\n}\n"),
        ("ok/findings.schema.json", r#"{"title": "Findings", "type": "string"}"#),
        ("third/main.rein", "/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n"),
        ("third/note.struct.rein", "/** A note. */\nexport default interface Note {\n  /** The summary. */\n  summary: string;\n}\n"),
    ];
    let (p, _folder) = linked_app("valid", &files);
    let errors = app_errors(&p);
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn an_unused_broken_import_of_a_linked_program_gives_no_error() {
    let app = app_calling("ok");
    let files = [
        ("app/main.rein", app.as_str()),
        ("ok/main.rein", "import { Ghost } from \"./ghost.struct\";\nimport { gone } from \"./gone\";\n\n/** Entry. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n"),
    ];
    let (p, _folder) = linked_app("unused", &files);
    let errors = app_errors(&p);
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn a_local_struct_copied_a_hundred_times_shares_the_linked_schema() {
    const COPIES: usize = 100;
    let home = std::env::temp_dir().join(format!("rein-core-copies-after-link-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let entry = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    write("types/main.rein", entry);
    write("types/findings.schema.json", r#"{"title": "Findings", "type": "string"}"#);
    write(
        "app/note.struct.rein",
        "import { Findings } from \"types/findings.schema\";\n\n/** A note. */\nexport default interface Note {\n  /** The findings. */\n  findings: Findings;\n}\n",
    );
    let answers: String = (0..COPIES)
        .map(|i| format!("  /** A note. */\n  const n{i}: @./note = await request(`Write a note.`);\n"))
        .collect();
    write(
        "app/other.rein",
        &format!("/** Ask for notes. */\n@timeout(0)\nexport default async function other() {{\n{answers}  return `Done.`;\n}}\n"),
    );
    write("app/main.rein", entry);
    let mut p = Project::load(&home.join("app")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    let loaded: Vec<Arc<UserSchema>> = (0..COPIES)
        .map(|i| {
            let note = p.files["other"].function.answer_struct(&format!("n{i}")).expect("n has a struct").as_ref();
            let note = note.expect("Note binds");
            let findings = note.fields.iter().find(|f| f.name.value == "findings").unwrap();
            let InputType::Format(FormatType::Schema(r)) = &findings.ty else { panic!("findings is a schema field") };
            r.loaded.clone().expect("findings has a schema").expect("findings loads")
        })
        .collect();
    assert!(loaded.iter().all(|s| Arc::ptr_eq(s, &loaded[0])), "each copy must share the one load of the schema");
}

#[test]
fn a_linked_program_does_not_add_branches() {
    let home = std::env::temp_dir().join(format!("rein-core-branches-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let _folder = TempFolder(home.clone());
    let write = |rel: &str, text: &str| {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    let ifs = "  if (a) { return `x`; }\n\n".repeat(21);
    write(
        "prog/main.rein",
        &format!("/** Big. */\n@timeout(0)\nexport default function main(\n  /** A. */\n  a: boolean,\n) {{\n{ifs}  return `y`;\n}}\n"),
    );
    write("root/main.rein", "/** Start. */\n@timeout(0)\nexport default function main() {\n  return @prog;\n}\n");
    let mut p = Project::load(&home.join("root")).unwrap();
    let programs = home.clone();
    p.link_programs(&move |name| {
        crate::flows::program(programs.join(name), crate::flows::Scope::User).ok_or(format!("no program `{name}`"))
    });
    assert_eq!(p.branches(), 0);
    assert!(p.branch_diagnostic().is_none());
    assert_eq!(Project::load(&home.join("prog")).unwrap().branches(), 21);
}
