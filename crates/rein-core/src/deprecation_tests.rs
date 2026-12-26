use super::*;
use crate::diagnostic::{Severity, DEPRECATED_CODE};
use crate::flows::{Flow, Scope};
use crate::project::Linked;
use crate::project_fixture::{project, TICKET_SCHEMA};
use std::path::PathBuf;

/// A project of the given (name, source) files, all in `/proj`.
fn project_of(files: &[(&str, &str)]) -> Project {
    let root = PathBuf::from("/proj");
    let sources = files
        .iter()
        .map(|(n, t)| (root.join(format!("{n}.rein")), t.to_string()))
        .collect();
    Project::from_sources(root, sources)
}

/// A project whose `main` is `main`, with the linked program `owner` written from the (name, source) pairs in `owner`.
fn with_owner(main: &str, owner: &[(&str, &str)]) -> Project {
    let mut project = project_of(&[("main", main)]);
    let root = PathBuf::from("/owner");
    let sources = owner.iter().map(|(n, t)| (root.join(format!("{n}.rein")), t.to_string())).collect();
    let flow = Flow {
        name: "owner".into(),
        scope: Scope::User,
        root: root.clone(),
        description: String::new(),
        entry: "main".into(),
        shadowed_by: None,
        version: None,
        engines_rein: None,
    };
    let linked = Linked { project: Box::new(Project::from_sources(root, sources)), entry: "main".into(), flow };
    project.programs.insert("owner".into(), Ok(linked));
    project
}

fn main_with(imports: &str, body: &str) -> String {
    format!("{imports}\n/** Entry. */\n@timeout(0)\nexport default function main() {{\n  {body}\n}}\n")
}

const FIX: &str = "/** Fix CI. */\nexport default function fix() {\n  return `Fix the CI.`;\n}\n";

/// The deprecation warnings of `main`, by message.
fn deprecations(project: &Project) -> Vec<String> {
    project.check()["main"]
        .iter()
        .filter(|d| d.is_deprecated())
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn removal_date_is_one_constant() {
    assert_eq!(IMPORT_REMOVAL_DATE, "2026-12-19");
}

#[test]
fn at_reference_to_a_function_gets_the_named_import_suggestion() {
    let project = project_of(&[("ci/fix", FIX), ("main", &main_with("", "return @./ci/fix;"))]);
    assert_eq!(
        deprecations(&project),
        vec![
            "`@./ci/fix` is deprecated and becomes an error on 2026-12-19; write `import { fix } from \"./ci/fix\";` and use `fix`. Run `rein migrate imports` to change every file"
        ]
    );
}

#[test]
fn at_reference_warning_is_a_warning_with_the_deprecated_code() {
    let project = project_of(&[("ci/fix", FIX), ("main", &main_with("", "return @./ci/fix;"))]);
    let diag = project.check()["main"]
        .iter()
        .find(|d| d.is_deprecated())
        .cloned()
        .unwrap();
    assert_eq!(diag.severity, Severity::Warning);
    assert_eq!(diag.code, Some(DEPRECATED_CODE));
}

#[test]
fn suggested_name_is_the_declared_name_not_the_last_segment() {
    let fix_ci = "/** Fix CI. */\nexport default function fixCi() {\n  return `Fix.`;\n}\n";
    let project = project_of(&[("ci/fix", fix_ci), ("main", &main_with("", "return @./ci/fix;"))]);
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0].contains("write `import { fixCi } from \"./ci/fix\";` and use `fixCi`"),
        "{msgs:?}"
    );
}

#[test]
fn unresolved_reference_suggests_the_last_path_segment() {
    let project = project_of(&[("main", &main_with("", "return @./ci/missing;"))]);
    let msgs = deprecations(&project);
    assert!(
        msgs[0].contains("write `import { missing } from \"./ci/missing\";`"),
        "{msgs:?}"
    );
}

#[test]
fn parent_path_reference_keeps_its_path_in_the_suggestion() {
    let project = project_of(&[("ci/fix", FIX), ("ci/run/main", &main_with("", "return @../fix;"))]);
    let diags = project.check();
    let msgs: Vec<_> = diags["ci/run/main"]
        .iter()
        .filter(|d| d.is_deprecated())
        .map(|d| d.message.clone())
        .collect();
    assert!(msgs[0].contains("write `import { fix } from \"../fix\";`"), "{msgs:?}");
}

#[test]
fn reference_in_a_call_gets_a_warning() {
    let tpl = "/** Template. */\nexport default function tpl(a: string) {\n  return `${a}`;\n}\n";
    let project = project_of(&[("tpl", tpl), ("main", &main_with("", "return @./tpl(a=\"x\");"))]);
    assert_eq!(deprecations(&project).len(), 1);
}

#[test]
fn await_of_a_reference_gets_a_warning() {
    let tpl = "/** Template. */\nexport default function tpl(a: string) {\n  return `${a}`;\n}\n";
    let project = project_of(&[
        ("tpl", tpl),
        ("main", "/** Entry. */\n@timeout(0)\nexport default async function main() {\n  /** Pick? */\n  const x: string = await @./tpl(a=\"x\");\n  return `${x}`;\n}\n"),
    ]);
    assert_eq!(deprecations(&project).len(), 1);
}

#[test]
fn struct_reference_suggests_a_struct_import_with_the_declared_name() {
    let message = "/** A message. */\nexport default interface Msg {\n  /** Opening? */\n  opening: string;\n}\n";
    let main = "/** Entry. */\n@timeout(0)\nexport default function main({ opening }: @./message) {\n  return `${opening}`;\n}\n";
    let project = project_of(&[("message.struct", message), ("main", main)]);
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].starts_with("`@./message` is deprecated"), "{msgs:?}");
    assert!(
        msgs[0].contains("write `import { Msg } from \"./message.struct\";` and use `Msg`"),
        "{msgs:?}"
    );
}

#[test]
fn program_struct_type_suggests_the_struct_import_from_its_file() {
    let owner_main = "/** Handle it. */\n@timeout(0)\nexport default function main() {\n  return `Done.`;\n}\n";
    let memo = "/** A memo. */\nexport default interface Memo {\n  /** One line. */\n  summary: string;\n}\n";
    let main = "/** Entry. */\n@timeout(0)\nexport default function main({ summary }: @owner/note) {\n  return `${summary}`;\n}\n";
    let project = with_owner(main, &[("main", owner_main), ("note.struct", memo)]);
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].starts_with("`@owner/note` is deprecated"), "{msgs:?}");
    assert!(msgs[0].contains("write `import { Memo } from \"owner/note.struct\";` and use `Memo`"), "{msgs:?}");
}

#[test]
fn unresolved_program_struct_type_capitalizes_the_last_segment() {
    let main = "/** Entry. */\n@timeout(0)\nexport default function main({ summary }: @owner/note) {\n  return `${summary}`;\n}\n";
    let project = project_of(&[("main", main)]);
    let msgs = deprecations(&project);
    assert!(msgs[0].contains("write `import { Note } from \"owner/note.struct\";`"), "{msgs:?}");
}

#[test]
fn unresolved_struct_reference_capitalizes_the_last_segment() {
    let main = "/** Entry. */\n@timeout(0)\nexport default function main({ opening }: @./ticket) {\n  return `${opening}`;\n}\n";
    let project = project_of(&[("main", main)]);
    let msgs = deprecations(&project);
    assert!(
        msgs[0].contains("write `import { Ticket } from \"./ticket.struct\";`"),
        "{msgs:?}"
    );
}

#[test]
fn program_reference_suggests_the_camel_cased_program_name() {
    let project = project_of(&[("main", &main_with("", "return @pr-handling;"))]);
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0].contains("write `import { prHandling } from \"pr-handling\";` and use `prHandling`"),
        "{msgs:?}"
    );
}

#[test]
fn program_entry_reference_suggests_the_bare_program_import() {
    let project = project_of(&[("main", &main_with("", "return @pr-handling/main;"))]);
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0].contains("write `import { prHandling } from \"pr-handling\";` and use `prHandling`"),
        "{msgs:?}"
    );
}

#[test]
fn linked_program_entry_reference_suggests_the_bare_program_import() {
    let project = crate::program_fixture::with_main(main_with("", "return @pr-handling/main;"));
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("from \"pr-handling\""), "{msgs:?}");
    assert!(!msgs[0].contains("from \"pr-handling/main\""), "{msgs:?}");
}

#[test]
fn named_import_use_is_not_a_deprecation() {
    let project = project_of(&[
        ("ci/fix", FIX),
        ("main", &main_with("import { fix } from \"./ci/fix\";", "return fix;")),
    ]);
    assert!(deprecations(&project).is_empty(), "{:?}", project.check()["main"]);
}

#[test]
fn at_inside_a_comment_or_doc_is_not_a_reference() {
    let main =
        "/** See @./ci/fix for the old form. */\n@timeout(0)\nexport default function main() {\n  // @./ci/fix\n  return `go`;\n}\n";
    let project = project_of(&[("ci/fix", FIX), ("main", main)]);
    assert!(deprecations(&project).is_empty(), "{:?}", project.check()["main"]);
}

#[test]
fn default_import_gets_the_named_import_warning() {
    let project = project_of(&[
        ("ci/fix", FIX),
        ("main", &main_with("import fix from \"./ci/fix\";", "return fix;")),
    ]);
    assert_eq!(
        deprecations(&project),
        vec![
            "default imports are deprecated and become an error on 2026-12-19; write `import { fix } from \"./ci/fix\"`"
        ]
    );
}

#[test]
fn default_import_suggests_the_declared_name() {
    let fix_ci = "/** Fix CI. */\nexport default function fixCi() {\n  return `Fix.`;\n}\n";
    let project = project_of(&[
        ("ci/fix", fix_ci),
        ("main", &main_with("import fix from \"./ci/fix\";", "return fix;")),
    ]);
    let msgs = deprecations(&project);
    assert!(
        msgs[0].contains("write `import { fixCi } from \"./ci/fix\"`"),
        "{msgs:?}"
    );
}

#[test]
fn default_schema_import_gets_the_named_import_warning_too() {
    let project = project(&[
        ("ticket.schema.json", TICKET_SCHEMA),
        ("ci/fix.rein", FIX),
        (
            "main.rein",
            &main_with("import Ticket from \"./ticket.schema\";\nimport fix from \"./ci/fix\";", "return fix;"),
        ),
    ]);
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert!(
        msgs.iter().any(|m| m.starts_with("default imports are deprecated")
            && m.contains("write `import { Ticket } from \"./ticket.schema\"`")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.starts_with("default imports are deprecated")
            && m.contains("write `import { fix } from \"./ci/fix\"`")),
        "{msgs:?}"
    );
}

#[test]
fn default_schema_import_with_another_name_suggests_the_title() {
    let project = project(&[
        ("ticket.schema.json", TICKET_SCHEMA),
        ("main.rein", &main_with("import Issue from \"./ticket.schema\";", "return `go`;")),
    ]);
    let msgs = deprecations(&project);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0].contains("write `import { Ticket } from \"./ticket.schema\"`"),
        "{msgs:?}"
    );
    assert!(!msgs[0].contains("Issue"), "{msgs:?}");
}

#[test]
fn deprecated_diagnostic_is_a_warning_and_other_diagnostics_are_not() {
    let warning = Diagnostic::warning(Span::default(), "w");
    let error = Diagnostic::error(Span::default(), "e");
    let deprecated = Diagnostic::deprecated(Span::default(), "d");
    assert!(deprecated.is_deprecated());
    assert_eq!(deprecated.severity, Severity::Warning);
    assert!(!warning.is_deprecated());
    assert!(!error.is_deprecated());
    assert_eq!(warning.code, None);
}

#[test]
fn deprecation_is_not_an_error_so_step_leaves_it_out() {
    // `step` keeps only the errors of `Project::check`. A deprecation must stay a warning for that to hold.
    let project = project_of(&[("ci/fix", FIX), ("main", &main_with("", "return @./ci/fix;"))]);
    let errors: Vec<_> = project.check()["main"]
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .cloned()
        .collect();
    assert!(errors.iter().all(|d| !d.is_deprecated()), "{errors:?}");
}
