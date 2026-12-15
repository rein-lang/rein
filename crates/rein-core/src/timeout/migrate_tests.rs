use super::*;

const PLAIN: &str = "/** Handle a PR. */\nexport default function main() {\n  return `hi`;\n}\n";

#[test]
fn inserts_timeout_zero_above_export_after_the_doc() {
    let want = "/** Handle a PR. */\n@timeout(0)\nexport default function main() {\n  return `hi`;\n}\n";
    assert_eq!(add_timeout_zero(PLAIN), want);
}

#[test]
fn keeps_the_indent_of_the_export_line() {
    let indented = "import { a } from \"./a\";\n\n  /** Hi. */\n  export default function main() {\n    return `hi`;\n  }\n";
    let out = add_timeout_zero(indented);
    assert!(out.contains("\n  @timeout(0)\n  export default function main()"), "{out}");
}

#[test]
fn a_second_run_changes_nothing() {
    let once = add_timeout_zero(PLAIN);
    assert_eq!(add_timeout_zero(&once), once);
}

#[test]
fn a_program_with_a_timeout_is_left_alone() {
    let timed = "/** Hi. */\n@timeout(\"10m\")\nexport default function main() {\n  return `hi`;\n}\n";
    assert_eq!(add_timeout_zero(timed), timed);
}

#[test]
fn a_file_that_does_not_parse_is_left_alone() {
    let broken = "export default function main() {\n";
    assert_eq!(add_timeout_zero(broken), broken);
}
