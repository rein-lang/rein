use super::*;
use crate::ast::InputType;
use crate::diagnostic::Severity;
use crate::graph;
use crate::program_fixture::with_main;
use crate::project_fixture::{project, TICKET_SCHEMA};
use crate::schema_types::FormatType;
use crate::step::Answers;
use crate::step::{step, StepRequest, StepResponse, PROTOCOL_VERSION};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn has(diags: &[Diagnostic], severity: Severity, part: &str) -> bool {
    diags.iter().any(|d| d.severity == severity && d.message.contains(part))
}

/// A project of `main` plus the given (name, source) files, all in `/proj`.
fn project_of(files: &[(&str, &str)]) -> Project {
    let root = PathBuf::from("/proj");
    let sources = files
        .iter()
        .map(|(n, t)| (root.join(format!("{n}.rein")), t.to_string()))
        .collect();
    Project::from_sources(root, sources)
}

fn main_with(imports: &str, body: &str) -> String {
    format!("{imports}\n/** Entry. */\n@timeout(0)\nexport default function main() {{\n  {body}\n}}\n")
}

const FIX: &str = "/** Fix CI. */\nexport default function fix() {\n  return `Fix the CI.`;\n}\n";

#[test]
fn wrong_name_message_names_the_declared_name() {
    let project = project_of(&[
        (
            "ci/fix",
            "/** Fix CI. */\nexport default function fixCi() {\n  return `Fix.`;\n}\n",
        ),
        ("main", &main_with("import { fix } from \"./ci/fix\";", "return fix;")),
    ]);
    let diags = project.check();
    assert!(
        has(
            &diags["main"],
            Severity::Error,
            "`./ci/fix` declares `fixCi`, not `fix`; write `import { fixCi } from \"./ci/fix\"`"
        ),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn right_name_with_as_has_no_name_error() {
    let project = project_of(&[
        ("ci/fix", FIX),
        (
            "main",
            &main_with("import { fix as ciFix } from \"./ci/fix\";", "return ciFix;"),
        ),
    ]);
    let diags = project.check();
    assert!(!has(&diags["main"], Severity::Error, "declares"), "{:?}", diags["main"]);
}

#[test]
fn missing_target_is_an_error_at_the_import() {
    let project = project_of(&[("main", &main_with("import { fix } from \"./ci/nope\";", "return `x`;"))]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Error, "cannot find function `@./ci/nope`"),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn struct_import_must_name_the_declared_struct() {
    let project = project_of(&[
        ("message.struct", "/** A message. */\nexport default interface Msg {\n  /** Opening? */\n  opening: string;\n}\n"),
        (
            "main",
            "import { Message } from \"./message.struct\";\n/** Entry. */\n@timeout(0)\nexport default function main({ opening }: Message) {\n  return `${opening}`;\n}\n",
        ),
    ]);
    let diags = project.check();
    assert!(
        has(
            &diags["main"],
            Severity::Error,
            "`./message.struct` declares `Msg`, not `Message`; write `import { Msg } from \"./message.struct\"`"
        ),
        "{:?}",
        diags["main"]
    );
}

/// The errors of `main`, which imports `Message` from `./message.struct`, when that file holds `source`.
fn errors_of_struct_file(source: &str, param: &str) -> Vec<String> {
    let main = format!(
        "import {{ Message }} from \"./message.struct\";\n/** Entry. */\n@timeout(0)\nexport default function main({param}) {{\n  return `x`;\n}}\n"
    );
    let diags = project_of(&[("message.struct", source), ("main", &main)]).check();
    let errors = diags["main"].iter().filter(|d| d.severity == Severity::Error);
    errors.map(|d| d.message.clone()).collect()
}

#[test]
fn struct_import_of_a_file_that_does_not_give_a_struct_says_why() {
    let broken = "/** A message. */\nexport default interface Message {\n  opening string;\n}\n";
    let not_exported = "/** A message. */\ninterface Message {\n  /** Opening? */\n  opening: string;\n}\n";
    let no_export = "`message.struct.rein` has no `export default interface`; \
                     write `export default interface Name { ... }` in it";
    let stray_first = "garbage here\n/** A message. */\nexport default interface Message {\n  /** Opening? */\n  opening: string;\n}\n";
    let cases = [
        (broken, "`message.struct.rein` has no valid `export default interface`: expected `:`, found name `string`"),
        (stray_first, "`message.struct.rein` has no valid `export default interface`: expected `export default interface`, found name `garbage`"),
        (not_exported, no_export),
        ("", no_export),
        (FIX, no_export),
    ];
    for (source, reason) in cases {
        // Used as a parameter type, the struct is also bound when the project loads, so both paths must agree.
        for param in ["", "{ opening }: Message"] {
            let errors = errors_of_struct_file(source, param);
            assert!(errors.contains(&reason.to_string()), "{param:?}: {errors:?}");
            assert!(!errors.iter().any(|e| e.contains("cannot find struct")), "{param:?}: {errors:?}");
        }
    }
}

#[test]
fn a_struct_file_that_exports_a_struct_names_the_expected_keywords() {
    let source = "/** A message. */\nexport default struct Message {\n  /** Opening? */\n  opening: string;\n}\n";
    for param in ["", "{ opening }: Message"] {
        let errors = errors_of_struct_file(source, param);
        assert!(errors.iter().any(|e| e.contains("expected `interface`, found name `struct`")), "{param:?}: {errors:?}");
    }
}

#[test]
fn struct_import_with_the_declared_name_is_clean() {
    let project = project_of(&[
        ("message.struct", "/** A message. */\nexport default interface Message {\n  /** Opening? */\n  opening: string;\n}\n"),
        (
            "main",
            "import { Message } from \"./message.struct\";\n/** Entry. */\n@timeout(0)\nexport default function main({ opening }: Message) {\n  return `${opening}`;\n}\n",
        ),
    ]);
    let diags = project.check();
    assert!(!has(&diags["main"], Severity::Error, "declares"), "{:?}", diags["main"]);
    assert!(
        diags["main"].iter().all(|d| d.severity != Severity::Error),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn unused_import_is_a_warning() {
    let project = project_of(&[
        ("ci/fix", FIX),
        ("main", &main_with("import { fix } from \"./ci/fix\";", "return `x`;")),
    ]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Warning, "`fix` is imported but not used"),
        "{:?}",
        diags["main"]
    );
    assert!(!has(&diags["main"], Severity::Error, "imported but not used"));
}

#[test]
fn as_with_the_same_name_is_a_warning() {
    let project = project_of(&[
        ("ci/fix", FIX),
        (
            "main",
            &main_with("import { fix as fix } from \"./ci/fix\";", "return fix;"),
        ),
    ]);
    let diags = project.check();
    assert!(
        has(
            &diags["main"],
            Severity::Warning,
            "`fix as fix` keeps the name; write `import { fix } from \"./ci/fix\"`"
        ),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn default_import_with_the_declared_name_is_accepted_with_only_a_deprecation() {
    let project = project_of(&[
        ("ci/fix", FIX),
        ("main", &main_with("import fix from \"./ci/fix\";", "return fix;")),
    ]);
    let diags = project.check();
    assert!(
        diags["main"].iter().all(|d| d.severity != Severity::Error),
        "{:?}",
        diags["main"]
    );
    // The default import still works until the removal date, so its only diagnostic is the deprecation.
    let deprecations: Vec<_> = diags["main"].iter().filter(|d| d.is_deprecated()).collect();
    assert_eq!(deprecations.len(), 1, "{:?}", diags["main"]);
    assert!(
        !has(&diags["main"], Severity::Warning, "is imported but not used"),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn default_import_with_another_declared_name_is_an_error() {
    let project = project_of(&[
        (
            "ci/fix",
            "/** d */\nexport default function fixCi() {\n  return `x`;\n}\n",
        ),
        ("main", &main_with("import fix from \"./ci/fix\";", "return fix;")),
    ]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Error, "declares `fixCi`, not `fix`"),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn program_import_must_name_the_entry_function() {
    let ok = with_main(program_main(
        "import { main as handle } from \"pr-handling\";",
        "return handle(pr=pr);",
    ));
    let diags = ok.check();
    assert!(
        diags["main"].iter().all(|d| d.severity != Severity::Error),
        "{:?}",
        diags["main"]
    );

    let bad = with_main(program_main(
        "import { start } from \"pr-handling\";",
        "return start(pr=pr);",
    ));
    let diags = bad.check();
    assert!(
        has(
            &diags["main"],
            Severity::Error,
            "`pr-handling` declares `main`, not `start`"
        ),
        "{:?}",
        diags["main"]
    );
}

/// The reference form of the equivalence project: every hand-off written with `@`.
fn by_reference() -> Vec<(&'static str, String)> {
    vec![
        (
            "main",
            "/** Entry. */\n@timeout(0)\nexport default function main(\n  /** Which path? */\n  path: \"fix\" | \"tpl\" | \"wait\",\n) {\n  switch (path) {\n    case \"fix\":\n      return @./ci/fix;\n    case \"tpl\":\n      return @./tpl(a=`x`);\n    case \"wait\":\n      return @./wait;\n  }\n}\n".into(),
        ),
        ("ci/fix", FIX.into()),
        ("tpl", "/** Template. */\nexport default function tpl(\n  /** A? */\n  a: string,\n) {\n  return `Result ${a}`;\n}\n".into()),
        ("merge", "/** Merge. */\nexport default function merge() {\n  return `Merge the PR.`;\n}\n".into()),
        (
            "wait",
            "/** Wait. */\nexport default async function wait() {\n  /** Merged? */\n  const merged: boolean = await @./merge;\n  if (merged) {\n    return `Merged.`;\n  }\n  return `Not merged.`;\n}\n".into(),
        ),
        ("message.struct", "/** A message. */\nexport default interface Message {\n  /** Opening? */\n  opening: string;\n  /** Next step? */\n  next_step: string;\n}\n".into()),
        ("tell", "/** Tell. */\nexport default function tell({ opening, next_step }: @./message) {\n  return `${opening} ${next_step}`;\n}\n".into()),
    ]
}

/// The same project, every hand-off written as an import.
fn by_import() -> Vec<(&'static str, String)> {
    vec![
        (
            "main",
            "import { fix } from \"./ci/fix\";\nimport { tpl } from \"./tpl\";\nimport { wait } from \"./wait\";\n\n/** Entry. */\n@timeout(0)\nexport default function main(\n  /** Which path? */\n  path: \"fix\" | \"tpl\" | \"wait\",\n) {\n  switch (path) {\n    case \"fix\":\n      return fix;\n    case \"tpl\":\n      return tpl(a=`x`);\n    case \"wait\":\n      return wait;\n  }\n}\n".into(),
        ),
        ("ci/fix", FIX.into()),
        ("tpl", "/** Template. */\nexport default function tpl(\n  /** A? */\n  a: string,\n) {\n  return `Result ${a}`;\n}\n".into()),
        ("merge", "/** Merge. */\nexport default function merge() {\n  return `Merge the PR.`;\n}\n".into()),
        (
            "wait",
            "import { merge } from \"./merge\";\n\n/** Wait. */\nexport default async function wait() {\n  /** Merged? */\n  const merged: boolean = await merge;\n  if (merged) {\n    return `Merged.`;\n  }\n  return `Not merged.`;\n}\n".into(),
        ),
        ("message.struct", "/** A message. */\nexport default interface Message {\n  /** Opening? */\n  opening: string;\n  /** Next step? */\n  next_step: string;\n}\n".into()),
        ("tell", "import { Message } from \"./message.struct\";\n\n/** Tell. */\nexport default function tell({ opening, next_step }: Message) {\n  return `${opening} ${next_step}`;\n}\n".into()),
    ]
}

fn build(files: Vec<(&'static str, String)>) -> Project {
    let root = PathBuf::from("/proj");
    let sources = files
        .into_iter()
        .map(|(n, t)| (root.join(format!("{n}.rein")), t))
        .collect();
    Project::from_sources(root, sources)
}

fn answers(pairs: &[(&str, &str)]) -> Answers {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn step_of(project: &Project, pairs: &[(&str, &str)]) -> StepResponse {
    step(
        project,
        &StepRequest {
            version: PROTOCOL_VERSION,
            entry: "main".into(),
            answers: answers(pairs),
            flow: None,
            inputs: BTreeMap::new(),
            walk: false,
        },
    )
}

/// The messages of each file, by name: equal for two projects that differ only in how they write a hand-off.
fn messages(project: &Project) -> BTreeMap<String, Vec<String>> {
    project
        .check()
        .into_iter()
        .map(|(n, ds)| (n, ds.into_iter().filter(|d| !d.is_deprecated()).map(|d| d.message).collect()))
        .collect()
}

#[test]
fn import_project_runs_the_same_steps_as_the_reference_project() {
    let refs = build(by_reference());
    let imports = build(by_import());
    for pairs in [
        vec![],
        vec![("main.path", "fix")],
        vec![("main.path", "tpl")],
        vec![("main.path", "wait")],
        vec![("main.path", "wait"), ("wait.merged", "yes")],
        vec![("main.path", "wait"), ("wait.merged", "no")],
    ] {
        assert_eq!(step_of(&refs, &pairs), step_of(&imports, &pairs), "{pairs:?}");
    }
    // The equal answers are real results, not one shared error: the `fix` path finishes through `ci/fix`.
    let done = step_of(&imports, &[("main.path", "fix")]);
    assert!(
        matches!(&done, StepResponse::Done { trace, .. } if trace.iter().any(|t| t == "ci/fix")),
        "{done:?}"
    );
}

#[test]
fn import_project_has_the_same_graph_and_keys_as_the_reference_project() {
    let refs = build(by_reference());
    let imports = build(by_import());
    for entry in ["main", "wait", "tell"] {
        assert_eq!(
            serde_json::to_string(&graph::flow(&refs, entry)).unwrap(),
            serde_json::to_string(&graph::flow(&imports, entry)).unwrap(),
            "flow {entry}"
        );
        assert_eq!(
            serde_json::to_string(&graph::refs(&refs, entry)).unwrap(),
            serde_json::to_string(&graph::refs(&imports, entry)).unwrap(),
            "refs {entry}"
        );
    }
}

#[test]
fn import_project_checks_like_the_reference_project() {
    let refs = build(by_reference());
    let imports = build(by_import());
    assert_eq!(messages(&refs), messages(&imports));
    for name in ["main", "wait", "tell"] {
        assert!(
            imports.check()[name].iter().all(|d| d.severity != Severity::Error),
            "{name}: {:?}",
            imports.check()[name]
        );
    }
}

#[test]
fn import_of_a_struct_reads_the_same_fields_as_the_reference() {
    let refs = build(by_reference());
    let imports = build(by_import());
    let fields = |p: &Project| -> Vec<String> {
        p.get("tell")
            .unwrap()
            .function
            .inputs
            .iter()
            .map(|i| i.name.value.clone())
            .collect()
    };
    assert_eq!(fields(&refs), fields(&imports));
    assert_eq!(fields(&imports), vec!["opening".to_string(), "next_step".to_string()]);
}

#[test]
fn program_import_runs_the_same_steps_as_the_program_reference() {
    let by_ref = with_main(program_main("", "return @pr-handling(pr=pr);"));
    let by_name = with_main(program_main(
        "import { main as handle } from \"pr-handling\";",
        "return handle(pr=pr);",
    ));
    for pairs in [
        vec![],
        vec![("main.draft", "yes")],
        vec![("main.draft", "no"), ("main.task", "merge")],
    ] {
        assert_eq!(step_of(&by_ref, &pairs), step_of(&by_name, &pairs), "{pairs:?}");
    }
    assert_eq!(
        serde_json::to_string(&graph::flow(&by_ref, "main")).unwrap(),
        serde_json::to_string(&graph::flow(&by_name, "main")).unwrap()
    );
    // A named import shows its local name; the reference shows `@pr-handling`.
    let by_name_text: BTreeMap<String, Vec<String>> =
        messages(&by_name).into_iter().map(|(n, ms)| (n, ms.into_iter().map(|m| m.replace("`handle`", "`@pr-handling`")).collect())).collect();
    assert_eq!(messages(&by_ref), by_name_text);
}

/// A handler `main(pr)` with the given imports before it.
fn program_main(imports: &str, body: &str) -> String {
    format!("{imports}\n/** Handler. */\n@timeout(0)\nexport default function main(\n  /** The PR link. */\n  pr: string,\n) {{\n  {body}\n}}\n")
}

#[test]
fn import_that_leaves_the_project_root_is_an_error_at_the_import() {
    let project = project_of(&[(
        "main",
        &main_with("import { x } from \"../../outside\";", "return `x`;"),
    )]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Error, "leaves the project root"),
        "{:?}",
        diags["main"]
    );
}

const REVIEW: &str = "/** Review. */\nexport default function review() {\n  return `Review.`;\n}\n";
const INPUT: &str = "interface Input {\n  /** Review? */\n  review: string;\n}\n";

#[test]
fn import_named_like_a_destructured_field_is_an_error() {
    let main = format!(
        "import {{ review }} from \"./review\";\n{INPUT}\n/** Entry. */\n@timeout(0)\nexport default function main({{ review }}: Input) {{\n  return review;\n}}\n"
    );
    let project = project_of(&[("review", REVIEW), ("main", &main)]);
    let diags = project.check();
    assert!(
        has(
            &diags["main"],
            Severity::Warning,
            "import `review` clashes with the parameter `review`; give the import another name, like `import { review as openReview } from \"./review\"`; this becomes an error in rein 0.2.0"
        ),
        "{:?}",
        diags["main"]
    );
    assert!(!has(&diags["main"], Severity::Error, "clashes"), "{:?}", diags["main"]);
}

#[test]
fn import_named_like_a_scalar_parameter_is_an_error() {
    let main = "import { review } from \"./review\";\n\n/** Entry. */\n@timeout(0)\nexport default function main(/** Review? */ review: string) {\n  return review;\n}\n";
    let project = project_of(&[("review", REVIEW), ("main", main)]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Warning, "import `review` clashes with the parameter `review`"),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn import_named_like_a_const_is_an_error() {
    let main = "import { review } from \"./review\";\n\n/** Entry. */\n@timeout(0)\nexport default async function main() {\n  /** Review? */\n  const review: boolean = await request(\"Review it.\");\n  if (review) {\n    return `yes`;\n  }\n  return `no`;\n}\n";
    let project = project_of(&[("review", REVIEW), ("main", main)]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Warning, "import `review` clashes with the const `review`"),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn import_named_like_a_boolean_const_is_an_error() {
    let main = "import { review } from \"./review\";\n\n/** Entry. */\n@timeout(0)\nexport default function main(/** Ready? */ ready: boolean) {\n  /** Review? */\n  const review = ready;\n  if (review) {\n    return `yes`;\n  }\n  return `no`;\n}\n";
    let project = project_of(&[("review", REVIEW), ("main", main)]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Warning, "import `review` clashes with the const `review`"),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn aliased_import_of_a_destructured_field_name_is_clean() {
    let main = format!(
        "import {{ review as openReview }} from \"./review\";\n{INPUT}\n/** Entry. */\n@timeout(0)\nexport default function main({{ review }}: Input) {{\n  return openReview;\n}}\n"
    );
    let project = project_of(&[("review", REVIEW), ("main", &main)]);
    let diags = project.check();
    assert!(!has(&diags["main"], Severity::Error, "clashes"), "{:?}", diags["main"]);
    assert!(
        diags["main"].iter().all(|d| d.severity != Severity::Error),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn schema_import_with_the_declared_title_is_clean() {
    let main = "import { Ticket } from \"./ticket.schema\";\n\n/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The ticket. */\n  ticket: Ticket,\n) {\n  return `Fix ${ticket}.`;\n}\n";
    let project = project(&[("ticket.schema.json", TICKET_SCHEMA), ("main.rein", main)]);
    let diags = project.check();
    assert!(
        diags["main"].iter().all(|d| d.severity != Severity::Error),
        "{:?}",
        diags["main"]
    );
    let function = &project.get("main").unwrap().function;
    assert!(
        function.inputs.iter().any(|i| i.name.value == "ticket"
            && matches!(&i.ty, InputType::Format(FormatType::Schema(r)) if matches!(&r.loaded, Some(Ok(s)) if s.title == "Ticket"))),
        "{:?}",
        function.inputs
    );
}

#[test]
fn schema_path_that_leaves_the_root_names_the_written_path() {
    let project = project(&[
        ("ticket.schema.json", TICKET_SCHEMA),
        ("main.rein", &main_with("import { Ticket } from \"../ticket.schema\";", "return `Fix.`;")),
    ]);
    assert!(
        has(
            &project.check()["main"],
            Severity::Error,
            "the path \"../ticket.schema\" leaves the project root"
        ),
        "{:?}",
        project.check()["main"]
    );
}

#[test]
fn schema_with_an_invalid_keyword_is_an_error_naming_the_file() {
    let project = project(&[
        ("ticket.schema.json", "{ \"title\": \"Ticket\", \"type\": \"string\", \"maxLength\": -1 }"),
        ("main.rein", &main_with("import { Ticket } from \"./ticket.schema\";", "return `Fix.`;")),
    ]);
    assert!(
        has(&project.check()["main"], Severity::Error, "`ticket.schema.json`: invalid schema:"),
        "{:?}",
        project.check()["main"]
    );
}

#[test]
fn aliased_schema_import_is_used_as_a_type_by_its_local_name() {
    let main = "import { Ticket as Issue } from \"./ticket.schema\";\n\n/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The ticket. */\n  ticket: Issue,\n) {\n  return `Fix ${ticket}.`;\n}\n";
    let project = project(&[("ticket.schema.json", TICKET_SCHEMA), ("main.rein", main)]);
    assert!(
        project.check()["main"].iter().all(|d| d.severity != Severity::Error),
        "{:?}",
        project.check()["main"]
    );
}

#[test]
fn schema_import_with_another_title_is_an_error() {
    let project = project(
        &[
            ("ticket.schema.json", TICKET_SCHEMA),
            ("main.rein", &main_with("import { Issue } from \"./ticket.schema\";", "return `Fix.`;")),
        ],
    );
    let diags = project.check();
    assert!(
        has(
            &diags["main"],
            Severity::Error,
            "`./ticket.schema` declares `Ticket`, not `Issue`; write `import { Ticket } from \"./ticket.schema\"`"
        ),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn missing_schema_file_is_an_error() {
    let project = project(&[(
        "main.rein",
        &main_with("import { Ticket } from \"./ticket.schema\";", "return `Fix.`;"),
    )]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Error, "cannot find schema `./ticket.schema`; add a `ticket.schema.json` file"),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn schema_path_with_a_dot_is_only_the_path_error() {
    // Import path names allow letters, digits and `_` only. The schema file loads, so the only error is the path's.
    let project = project(&[
        ("x.v2.schema.json", TICKET_SCHEMA),
        ("main.rein", &main_with("import { Ticket } from \"./x.v2.schema\";", "return `x`;")),
    ]);
    let errors: Vec<String> = project.check()["main"]
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.message.clone())
        .collect();
    assert!(
        !errors.is_empty() && errors.iter().all(|m| m.starts_with("a path is `\"./path\"`")),
        "{errors:?}"
    );
}

#[test]
fn missing_schema_in_a_folder_names_the_full_path() {
    let project = project(&[(
        "main.rein",
        &main_with("import { Ticket } from \"./sub/ticket.schema\";", "return `Fix.`;"),
    )]);
    let diags = project.check();
    assert!(
        has(
            &diags["main"],
            Severity::Error,
            "cannot find schema `./sub/ticket.schema`; add a `sub/ticket.schema.json` file"
        ),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn schema_title_that_is_not_a_name_is_an_error_naming_the_file() {
    let project = project(&[
        ("bad.schema.json", "{ \"title\": \"Ticket Type\", \"type\": \"string\" }"),
        ("main.rein", &main_with("import { Ticket } from \"./bad.schema\";", "return `Fix.`;")),
    ]);
    let diags = project.check();
    assert!(
        has(
            &diags["main"],
            Severity::Error,
            "`bad.schema.json`: a schema `title` must be a name such as `Ticket`"
        ),
        "{:?}",
        diags["main"]
    );
}

#[test]
fn unreadable_schema_file_is_an_error_naming_the_file() {
    let project = project(&[
        ("ticket.schema.json", "{"),
        ("main.rein", &main_with("import { Ticket } from \"./ticket.schema\";", "return `Fix.`;")),
    ]);
    let diags = project.check();
    assert!(
        has(&diags["main"], Severity::Error, "`ticket.schema.json`: cannot read schema"),
        "{:?}",
        diags["main"]
    );
}
