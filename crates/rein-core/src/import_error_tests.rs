use super::*;

#[test]
fn an_unlinked_program_gives_the_rein_list_hint() {
    let e = ImportTypeError::NotLinked("ghost".into());
    assert_eq!(e.to_string(), "cannot find program `ghost`; run `rein list` to list programs");
}

#[test]
fn a_program_that_is_not_a_dependency_names_the_package_and_the_fix() {
    let e = ImportTypeError::NotDependency { program: "owner".into(), package: "prog".into() };
    assert_eq!(
        e.to_string(),
        "program `owner` is not a dependency of `prog`; add it to `dependencies` in package.json, such as with `pnpm add owner`"
    );
}

#[test]
fn a_program_error_names_the_program_for_the_schema_and_the_struct() {
    let schema = ImportTypeError::SchemaLoad { program: "owner".into(), reason: "`findings.schema.json`: bad".into() };
    let struct_ = ImportTypeError::InProgram { program: "owner".into(), reason: "cannot find struct".into() };
    assert_eq!(schema.to_string(), "program `owner`: `findings.schema.json`: bad");
    assert_eq!(struct_.to_string(), "program `owner`: cannot find struct");
}

#[test]
fn a_broken_program_names_the_program_the_file_and_the_fix() {
    let e = ImportTypeError::BrokenProgram {
        program: "owner".into(),
        from: "@owner/main".into(),
        reason: "cannot find function `@./gone`".into(),
    };
    assert_eq!(
        e.to_string(),
        "program `owner` has an error in `@owner/main`: cannot find function `@./gone`; fix it in that program, \
         or install a version of `owner` that has the fix"
    );
}

#[test]
fn a_hand_off_error_names_the_function_and_the_target() {
    let e = ImportTypeError::HandOff { from: "@owner/main".into(), target: "other/main".into(), reason: "cannot find function".into() };
    assert_eq!(e.to_string(), "`@owner/main` hands off to `@other/main`: cannot find function");
}

#[test]
fn an_imported_type_error_names_the_file_and_the_path() {
    let e = ImportTypeError::ImportedType { from: "@owner/main".into(), path: "third/note.struct".into(), reason: "cannot find struct".into() };
    assert_eq!(e.to_string(), "`@owner/main` imports `third/note.struct`: cannot find struct");
}

#[test]
fn a_missing_type_names_the_program_and_the_path() {
    let e = ImportTypeError::MissingType { program: "owner".into(), path: "owner/gone.schema".into() };
    assert!(e.to_string().starts_with("program `owner` has no type `owner/gone.schema`;"), "{e}");
}

#[test]
fn a_link_failure_names_its_program_once() {
    let e = ImportTypeError::LinkFailed { program: "owner".into(), reason: "cannot read its files: denied".into() };
    assert_eq!(e.to_string(), "program `owner`: cannot read its files: denied");
}

#[test]
fn a_lookup_failure_keeps_the_message_of_the_lookup() {
    let e = ImportTypeError::Lookup("unknown program `owner`; run `rein list` to list programs".into());
    assert_eq!(e.to_string(), "unknown program `owner`; run `rein list` to list programs");
}
