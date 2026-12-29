use super::*;
use std::fs;
use std::path::PathBuf;

/// Loads an example project from `examples/rein`, by its folder name.
fn project(name: &str) -> Project {
    let root = PathBuf::from(format!(
        "{}/../../examples/rein/{name}",
        env!("CARGO_MANIFEST_DIR")
    ));
    Project::load(&root).unwrap()
}

/// The 1-based line of the first line of `file` in `name` that contains `needle`.
fn line_with(name: &str, file: &str, needle: &str) -> usize {
    let path = format!(
        "{}/../../examples/rein/{name}/{file}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = fs::read_to_string(path).unwrap();
    text.lines()
        .position(|l| l.contains(needle))
        .map(|i| i + 1)
        .unwrap()
}

#[test]
fn question_is_the_line_that_first_tests_it() {
    let p = project("pr-handling");
    let main = p.get("main").unwrap();
    assert_eq!(
        question(main, "draft"),
        line_with("pr-handling", "main.rein", "if (draft)")
    );
    assert_eq!(
        question(main, "task"),
        line_with("pr-handling", "main.rein", "switch (task)")
    );
}

#[test]
fn handoff_is_the_return_that_calls_the_target() {
    let main = "import { merge } from \"./merge\";\n/** Entry. */\n@timeout(0)\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  return merge(pr=pr);\n}\n";
    let root = std::env::temp_dir().join(format!("rein-lines-handoff-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("main.rein"), main).unwrap();
    fs::write(root.join("merge.rein"), "/** Merge. */\nexport default function merge(\n  /** The link. */\n  pr: string,\n) {\n  const text = `done ${pr}`;\n  return text;\n}\n").unwrap();
    fs::write(root.join("rein.json"), "{\n  \"entry\": \"main.rein\"\n}\n").unwrap();
    let p = Project::load(&root).unwrap();
    let line = main
        .lines()
        .position(|l| l.contains("merge(pr=pr)"))
        .map(|i| i + 1)
        .unwrap();
    assert_eq!(handoff(&p, "main", "merge"), line);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn done_is_the_return_that_gives_the_text() {
    let p = project("pr-handling");
    let text = "Merge the pull request https://example.test/pull/1. Then delete its branch.";
    let expected = line_with("pr-handling", "merge.rein", "Merge the pull request");
    assert_eq!(done(&p, "merge", text), expected);
}

#[test]
fn a_parameter_struct_from_an_import_resolves() {
    let root = std::env::temp_dir().join(format!("rein-lines-struct-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let ticket = "/** A ticket. */\nexport default interface Ticket {\n  /** Title. */\n  title: string;\n  /** VIP? */\n  vip: boolean;\n  /** Kind. */\n  kind: \"bug\" | \"task\";\n}\n";
    let main = "import { Ticket } from \"./ticket.struct\";\n\n/** Entry. */\nexport default function main({ title, vip, kind }: Ticket) {\n  if (vip) {\n    return `VIP ${title}`;\n  }\n  switch (kind) {\n    case \"bug\":\n      return `Bug ${title}`;\n    case \"task\":\n      return `Task ${title}`;\n  }\n}\n";
    fs::write(root.join("ticket.struct.rein"), ticket).unwrap();
    fs::write(root.join("main.rein"), main).unwrap();
    fs::write(root.join("rein.json"), "{\n  \"entry\": \"main.rein\"\n}\n").unwrap();
    let at = |needle: &str| main.lines().position(|l| l.contains(needle)).unwrap() + 1;
    let lines = stoppable(&root.join("main.rein"), None).unwrap();
    assert!(lines.contains(&at("if (vip)")), "{lines:?}");
    assert!(lines.contains(&at("switch (kind)")), "{lines:?}");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_file_with_a_syntax_error_is_refused_with_its_line() {
    let root = std::env::temp_dir().join(format!("rein-lines-syntax-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let main = "/** Entry. */\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  return `x` +;\n}\n";
    fs::write(root.join("main.rein"), main).unwrap();
    fs::write(root.join("rein.json"), "{\n  \"entry\": \"main.rein\"\n}\n").unwrap();
    let err = stoppable(&root.join("main.rein"), None).unwrap_err();
    assert!(matches!(err, DapError::Syntax { line: 6, .. }), "{err}");
    assert!(err.to_string().contains("fix the syntax error"), "{err}");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_file_that_does_not_exist_is_unreadable() {
    let path = std::env::temp_dir()
        .join(format!("rein-lines-missing-{}", std::process::id()))
        .join("gone.rein");
    let err = stoppable(&path, None).unwrap_err();
    assert!(matches!(err, DapError::Unreadable(_)), "{err}");
    assert!(err.to_string().starts_with("cannot read "), "{err}");
}

#[test]
fn a_return_that_gives_the_same_text_as_an_earlier_one_is_not_stoppable() {
    let root = std::env::temp_dir().join(format!("rein-lines-twice-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let main = "/** Entry. */\nexport default function main(\n  /** The link. */\n  pr: string,\n) {\n  if (pr) {\n    return \"Same text.\";\n  }\n  return \"Same text.\";\n}\n";
    fs::write(root.join("main.rein"), main).unwrap();
    fs::write(root.join("rein.json"), "{\n  \"entry\": \"main.rein\"\n}\n").unwrap();
    let lines = stoppable(&root.join("main.rein"), None).unwrap();
    let at = |needle: &str| main.lines().position(|l| l.contains(needle)).unwrap() + 1;
    assert!(lines.contains(&at("return \"Same text.\";")), "{lines:?}");
    assert!(
        !lines.contains(&(at("return \"Same text.\";") + 2)),
        "{lines:?}"
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_file_under_a_hidden_folder_is_checked_in_its_own_folder() {
    let root = std::env::temp_dir().join(format!("rein-lines-hidden-{}", std::process::id()));
    let folder = root.join(".flow");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        root.join("main.rein"),
        "/** Entry. */\nexport default function main() {\n  return \"Top.\";\n}\n",
    )
    .unwrap();
    fs::write(root.join("rein.json"), "{\n  \"entry\": \"main.rein\"\n}\n").unwrap();
    let other = "/** Other. */\nexport default function other() {\n  return \"Hidden.\";\n}\n";
    fs::write(folder.join("other.rein"), other).unwrap();
    let file = folder.join("other.rein");
    assert_eq!(stoppable(&file, None).unwrap(), BTreeSet::from([3]));
    let launched = scopes::load_linked(&folder).unwrap();
    assert_eq!(
        stoppable(&file, Some(&launched)).unwrap(),
        BTreeSet::from([3])
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn request_is_the_line_of_the_await() {
    let p = project("support-ticket");
    let faq = p.get("faq").unwrap();
    assert_eq!(
        request(faq, "solved"),
        line_with("support-ticket", "faq.rein", "await request")
    );
}

#[test]
fn a_file_under_a_symlink_is_checked_in_the_launched_program() {
    let base = std::env::temp_dir().join(format!("rein-lines-link-{}", std::process::id()));
    let real = base.join("real");
    fs::create_dir_all(&real).unwrap();
    fs::write(
        real.join("main.rein"),
        "/** Entry. */\nexport default function main() {\n  return \"Top.\";\n}\n",
    )
    .unwrap();
    fs::write(real.join("rein.json"), "{\n  \"entry\": \"main.rein\"\n}\n").unwrap();
    std::os::unix::fs::symlink(&real, base.join("alias")).unwrap();
    let launched = scopes::load_linked(&real).unwrap();
    let lines = stoppable(&base.join("alias").join("main.rein"), Some(&launched)).unwrap();
    assert_eq!(lines, BTreeSet::from([3]));
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_file_under_target_is_checked_in_its_own_folder() {
    let root = std::env::temp_dir().join(format!("rein-lines-target-{}", std::process::id()));
    let folder = root.join("target");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        root.join("main.rein"),
        "/** Entry. */\nexport default function main() {\n  return \"Top.\";\n}\n",
    )
    .unwrap();
    fs::write(root.join("rein.json"), "{\n  \"entry\": \"main.rein\"\n}\n").unwrap();
    fs::write(
        folder.join("side.rein"),
        "/** Side. */\nexport default function side() {\n  return \"Side.\";\n}\n",
    )
    .unwrap();
    assert_eq!(
        stoppable(&folder.join("side.rein"), None).unwrap(),
        BTreeSet::from([3])
    );
    fs::remove_dir_all(&root).unwrap();
}
