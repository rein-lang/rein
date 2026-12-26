use std::path::PathBuf;

use super::*;
use crate::program_fixture::with_main;
use crate::project_fixture::TICKET_SCHEMA;

const FIX: &str = "export default function fix() {\n  return `ok`;\n}\n";
const MESSAGE: &str = "export default interface Message {\n  /** Opening. */\n  opening: string;\n}\n";

/// A project with `main.rein` as `main` and each `(name, text)` as one more file. Names are project paths.
fn project(main: &str, others: &[(&str, &str)]) -> Project {
    let mut sources = vec![(PathBuf::from("/p/main.rein"), main.to_string())];
    for (name, text) in others {
        sources.push((PathBuf::from(format!("/p/{name}.rein")), text.to_string()));
    }
    Project::from_sources(PathBuf::from("/p"), sources)
}

fn migrate(main: &str, others: &[(&str, &str)]) -> Migration {
    migrate_text(&project(main, others), "main", main)
}

#[test]
fn function_reference_becomes_a_named_import_above_the_doc() {
    let main = "/** Go. */\n@timeout(0)\nexport default function main() {\n  return @./ci/fix;\n}\n";
    let out = migrate(main, &[("ci/fix", FIX)]);
    assert_eq!(
        out.text,
        "import { fix } from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return fix;\n}\n"
    );
    assert!(out.warnings.is_empty());
}

#[test]
fn migrate_one_converts_only_the_selected_reference() {
    let main = "/** Go. */\n@timeout(0)\nexport default function main() {\n  return @./ci/fix;\n  return @./other;\n}\n";
    let other = "export default function other() {\n  return `o`;\n}\n";
    let p = project(main, &[("ci/fix", FIX), ("other", other)]);
    let at = main.find("@./ci/fix").unwrap();
    let out = migrate_one(&p, "main", main, Span::new(at, at + "@./ci/fix".len()));
    assert_eq!(
        out.text,
        "import { fix } from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return fix;\n  return @./other;\n}\n"
    );
    assert!(out.warnings.is_empty());
}

#[test]
fn migrate_one_converts_only_the_selected_default_import() {
    let main = "import ciFix from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return ciFix;\n  return @./other;\n}\n";
    let other = "export default function other() {\n  return `o`;\n}\n";
    let p = project(main, &[("ci/fix", FIX), ("other", other)]);
    let stmt = main.find(';').unwrap() + 1;
    let out = migrate_one(&p, "main", main, Span::new(0, stmt));
    assert_eq!(
        out.text,
        "import { fix } from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return fix;\n  return @./other;\n}\n"
    );
}

#[test]
fn struct_reference_names_the_struct_in_a_parameter_type() {
    let main = "export default function tell({ opening }: @./message) {\n  return opening;\n}\n";
    let out = migrate(main, &[("message.struct", MESSAGE)]);
    assert_eq!(
        out.text,
        "import { Message } from \"./message.struct\";\n\nexport default function tell({ opening }: Message) {\n  return opening;\n}\n"
    );
}

#[test]
fn default_import_keeps_the_declared_name_and_renames_its_uses() {
    let main = "import ciFix from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return ciFix;\n}\n";
    let out = migrate(main, &[("ci/fix", FIX)]);
    assert_eq!(
        out.text,
        "import { fix } from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return fix;\n}\n"
    );
}

#[test]
fn a_clashing_name_gets_an_alias_from_the_path() {
    let main = "export default function main() {\n  return @./a/fix;\n  return @./b/fix;\n}\n";
    let out = migrate(main, &[("a/fix", FIX), ("b/fix", FIX)]);
    assert_eq!(
        out.text,
        "import { fix } from \"./a/fix\";\nimport { fix as bFix } from \"./b/fix\";\n\nexport default function main() {\n  return fix;\n  return bFix;\n}\n"
    );
}

#[test]
fn a_reference_that_clashes_with_the_own_function_gets_an_alias() {
    let main = "export default function fix() {\n  return @./ci/fix;\n}\n";
    let out = migrate(main, &[("ci/fix", FIX)]);
    assert_eq!(
        out.text,
        "import { fix as ciFix } from \"./ci/fix\";\n\nexport default function fix() {\n  return ciFix;\n}\n"
    );
}

#[test]
fn strings_and_comments_keep_their_at_signs() {
    let main = "// see @./ci/fix\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return \"@./ci/fix\";\n}\n";
    let out = migrate(main, &[("ci/fix", FIX)]);
    assert_eq!(out.text, main);
    assert!(out.warnings.is_empty());
}

#[test]
fn a_second_run_changes_nothing() {
    let main = "/** Go. */\n@timeout(0)\nexport default function main() {\n  return @./ci/fix;\n}\n";
    let others = [("ci/fix", FIX)];
    let once = migrate(main, &others);
    let twice = migrate(&once.text, &others);
    assert_eq!(twice.text, once.text);
}

#[test]
fn a_named_import_that_exists_is_reused_without_a_new_line() {
    let main =
        "import { fix } from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return @./ci/fix;\n}\n";
    let out = migrate(main, &[("ci/fix", FIX)]);
    assert_eq!(
        out.text,
        "import { fix } from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return fix;\n}\n"
    );
}

#[test]
fn a_new_import_goes_after_the_existing_imports() {
    let main =
        "import { other } from \"./other\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return @./ci/fix;\n}\n";
    let out = migrate(main, &[("ci/fix", FIX)]);
    assert_eq!(
        out.text,
        "import { other } from \"./other\";\nimport { fix } from \"./ci/fix\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return fix;\n}\n"
    );
}

#[test]
fn an_unresolved_reference_stays_with_a_warning() {
    let main = "export default function main() {\n  return @./missing;\n}\n";
    let out = migrate(main, &[]);
    assert_eq!(out.text, main);
    assert_eq!(out.warnings.len(), 1);
    assert!(
        out.warnings[0].message.contains("`@./missing` is not migrated"),
        "{:?}",
        out.warnings
    );
}

#[test]
fn a_program_reference_imports_the_entry_by_its_declared_name() {
    let main = "export default function main() {\n  return @pr-handling(pr=pr);\n}\n";
    let project = with_main(main.to_string());
    let out = migrate_text(&project, "main", main);
    assert_eq!(
        out.text,
        "import { main as prHandling } from \"pr-handling\";\n\nexport default function main() {\n  return prHandling(pr=pr);\n}\n"
    );
}

#[test]
fn a_bad_import_line_leaves_the_file_alone() {
    let main = "import * as all from \"./ci/fix\";\n@timeout(0)\nexport default function main() {\n  return @./ci/fix;\n}\n";
    let out = migrate(main, &[("ci/fix", FIX)]);
    assert_eq!(out.text, main);
    assert_eq!(out.warnings.len(), 1);
}

#[test]
fn a_program_entry_reference_imports_from_the_bare_program_name() {
    let main = "export default function main(\n  /** The PR link. */\n  pr: string,\n) {\n  return @pr-handling/main(pr=pr);\n}\n";
    let out = migrate_text(&with_main(main.to_string()), "main", main);
    assert_eq!(
        out.text,
        "import { main as prHandling } from \"pr-handling\";\n\nexport default function main(\n  /** The PR link. */\n  pr: string,\n) {\n  return prHandling(pr=pr);\n}\n"
    );
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn a_migrated_program_entry_reference_passes_the_import_check() {
    let main = "/** Handle a PR. */\n@timeout(0)\nexport default function main(\n  /** The PR link. */\n  pr: string,\n) {\n  return @pr-handling/main(pr=pr);\n}\n";
    let out = migrate_text(&with_main(main.to_string()), "main", main);
    let checked = with_main(out.text).check();
    let errors: Vec<_> = checked["main"]
        .iter()
        .filter(|d| d.severity == crate::diagnostic::Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

const REVIEW: &str = "/** Review. */\nexport default function review() {\n  return `ok`;\n}\n";
const INPUT: &str = "interface Input {\n  /** Review? */\n  review: string;\n}\n";

#[test]
fn a_reference_named_like_a_destructured_field_gets_an_alias() {
    let main = format!("{INPUT}\n/** Go. */\n@timeout(0)\nexport default function main({{ review }}: Input) {{\n  return @./review;\n}}\n");
    let out = migrate(&main, &[("review", REVIEW)]);
    assert_eq!(
        out.text,
        format!("import {{ review as review2 }} from \"./review\";\n\n{INPUT}\n/** Go. */\n@timeout(0)\nexport default function main({{ review }}: Input) {{\n  return review2;\n}}\n")
    );
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn a_reference_named_like_a_scalar_parameter_gets_an_alias() {
    let main = "/** Go. */\n@timeout(0)\nexport default function main(/** Review? */ review: string) {\n  return @./review;\n}\n";
    let out = migrate(main, &[("review", REVIEW)]);
    assert_eq!(
        out.text,
        "import { review as review2 } from \"./review\";\n\n/** Go. */\n@timeout(0)\nexport default function main(/** Review? */ review: string) {\n  return review2;\n}\n"
    );
}

#[test]
fn a_reference_named_like_a_const_gets_an_alias() {
    let main = "/** Go. */\n@timeout(0)\nexport default async function main() {\n  /** Review? */\n  const review: boolean = await request(\"Review it.\");\n  return @./review;\n}\n";
    let out = migrate(main, &[("review", REVIEW)]);
    assert_eq!(
        out.text,
        "import { review as review2 } from \"./review\";\n\n/** Go. */\n@timeout(0)\nexport default async function main() {\n  /** Review? */\n  const review: boolean = await request(\"Review it.\");\n  return review2;\n}\n"
    );
}

#[test]
fn a_default_import_named_like_a_field_stays_with_a_warning() {
    let main = format!("import review from \"./review\";\n\n{INPUT}\n/** Go. */\n@timeout(0)\nexport default function main({{ review }}: Input) {{\n  return review;\n}}\n");
    let out = migrate(&main, &[("review", REVIEW)]);
    assert_eq!(out.text, main);
    assert_eq!(out.warnings.len(), 1);
    assert!(out.warnings[0].message.contains("`./review` is not migrated"), "{:?}", out.warnings);
}

#[test]
fn a_default_import_of_an_unlinked_program_gives_the_rein_list_hint() {
    let main = "import pr from \"ghost\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return pr;\n}\n";
    let out = migrate(main, &[]);
    assert_eq!(out.warnings.len(), 1, "{:?}", out.warnings);
    assert!(
        out.warnings[0].message.contains("`ghost` is not migrated: cannot find program `ghost`; run `rein list` to list programs"),
        "{:?}",
        out.warnings
    );
}

#[test]
fn a_migrated_destructured_field_clash_passes_the_import_check() {
    let main = format!("{INPUT}\n/** Go. */\n@timeout(0)\nexport default function main({{ review }}: Input) {{\n  return @./review;\n}}\n");
    let others = [("review", REVIEW)];
    let out = migrate(&main, &others);
    let checked = project(&out.text, &others).check();
    let errors: Vec<_> = checked["main"]
        .iter()
        .filter(|d| d.severity == crate::diagnostic::Severity::Error || d.message.contains("clashes"))
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

const TICKET_IMPORT: &str = "import Ticket from \"./ticket.schema\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return `go`;\n}\n";

fn schema_project(main: &str) -> Project {
    crate::project_fixture::project(&[("ticket.schema.json", TICKET_SCHEMA), ("main.rein", main)])
}

#[test]
fn a_default_schema_import_becomes_a_named_schema_import() {
    let out = migrate_text(&schema_project(TICKET_IMPORT), "main", TICKET_IMPORT);
    assert_eq!(
        out.text,
        "import { Ticket } from \"./ticket.schema\";\n\n/** Go. */\n@timeout(0)\nexport default function main() {\n  return `go`;\n}\n"
    );
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn a_default_schema_import_renames_its_uses_to_the_title() {
    let main = "import Issue from \"./ticket.schema\";\n\n/** Go. */\n@timeout(0)\nexport default function main(\n  /** The ticket. */\n  ticket: Issue,\n) {\n  return `go`;\n}\n";
    let out = migrate_text(&schema_project(main), "main", main);
    assert_eq!(
        out.text,
        "import { Ticket } from \"./ticket.schema\";\n\n/** Go. */\n@timeout(0)\nexport default function main(\n  /** The ticket. */\n  ticket: Ticket,\n) {\n  return `go`;\n}\n"
    );
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn a_default_schema_import_next_to_a_named_one_reuses_the_name() {
    let main = "import { Ticket } from \"./ticket.schema\";\nimport Issue from \"./ticket.schema\";\n\n/** Go. */\n@timeout(0)\nexport default function main(\n  /** The ticket. */\n  ticket: Issue,\n) {\n  return `go`;\n}\n";
    let out = migrate_text(&schema_project(main), "main", main);
    assert!(!out.text.contains("import Issue"), "{}", out.text);
    assert!(out.text.contains("ticket: Ticket,"), "{}", out.text);
    assert_eq!(out.text.matches("ticket.schema").count(), 1, "{}", out.text);
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}
