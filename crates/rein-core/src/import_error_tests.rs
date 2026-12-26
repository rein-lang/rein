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
fn a_missing_type_names_the_program_and_the_path() {
    let e = ImportTypeError::MissingType { program: "owner".into(), path: "owner/gone.schema".into() };
    assert!(e.to_string().starts_with("program `owner` has no type `owner/gone.schema`;"), "{e}");
}

#[test]
fn a_link_failure_whose_reason_names_the_program_keeps_the_reason() {
    let e = ImportTypeError::LinkFailed { program: "owner".into(), reason: "cannot read program `owner`: denied".into() };
    assert_eq!(e.to_string(), "cannot read program `owner`: denied");
}

#[test]
fn a_link_failure_whose_reason_does_not_name_the_program_names_it() {
    let e = ImportTypeError::LinkFailed { program: "owner".into(), reason: "no program found".into() };
    assert_eq!(e.to_string(), "program `owner`: no program found");
}
