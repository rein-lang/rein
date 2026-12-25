//! A program imports a schema type and a shared struct of another installed program. Programs come from a temp
//! REIN_HOME.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn rein(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(args)
        .env("REIN_HOME", home)
        .env("REIN_SYSTEM_DIRS", home.join("none"))
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr)
}

const SCHEMA: &str = r#"{"title": "Findings", "type": "string", "pattern": "^\\[.*\\]$"}"#;

const STRUCT: &str = "import { Findings } from \"./findings.schema\";\n\n/**\n * One review.\n */\nexport default interface Message {\n  /** What the review found, in one line. */\n  summary: string;\n  /** The findings, as a JSON array. */\n  findings: Findings;\n}\n";

const HANDLER: &str = "/** Handle reviews. */\n@timeout(0)\nexport default function main() {\n  return `Handle the reviews.`;\n}\n";

fn reviewer(imports: &str) -> String {
    format!("{imports}/** Review the UX. */\n@timeout(0)\nexport default async function main(\n  /** The findings of the last review. */\n  prior: Findings,\n) {{\n  /** The review. */\n  const review: Message = await request(`Review the UX after ${{prior}}.`);\n  return `Post ${{review.summary}}.`;\n}}\n")
}

const IMPORTS: &str = "import { Findings } from \"review-handler/findings.schema\";\nimport { Message } from \"review-handler/message.struct\";\n\n";

const DEPENDS: &str = r#"{"name": "ux-review", "dependencies": {"review-handler": "1"}}"#;

fn sandbox(tag: &str, imports: &str, package: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("rein-types-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let handler = home.join("review-handler");
    fs::create_dir_all(&handler).unwrap();
    fs::write(handler.join("main.rein"), HANDLER).unwrap();
    fs::write(handler.join("findings.schema.json"), SCHEMA).unwrap();
    fs::write(handler.join("message.struct.rein"), STRUCT).unwrap();
    let ux = home.join("ux-review");
    fs::create_dir_all(&ux).unwrap();
    fs::write(ux.join("main.rein"), reviewer(imports)).unwrap();
    fs::write(ux.join("package.json"), package).unwrap();
    home
}

#[test]
fn a_program_uses_the_schema_and_struct_of_another_program() {
    let home = sandbox("ok", IMPORTS, DEPENDS);
    let out = rein(&home, &["check", home.join("ux-review").to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out));

    let out = rein(&home, &["step", "ux-review", "--input", "prior=nope", "--json"]);
    assert!(text(&out).contains("`prior` does not match `Findings`"), "{}", text(&out));

    let out = rein(&home, &["step", "ux-review", "--input", "prior=[]", "--json"]);
    let step = text(&out);
    assert!(step.contains("main.review") && step.contains("\"pattern\""), "{step}");

    let bad = "main.review={\"summary\":\"ok\",\"findings\":\"none\"}";
    let out = rein(&home, &["step", "ux-review", "--input", "prior=[]", "--answer", bad, "--json"]);
    assert!(text(&out).contains("does not match `Findings`"), "{}", text(&out));

    let good = "main.review={\"summary\":\"two issues\",\"findings\":\"[1,2]\"}";
    let out = rein(&home, &["step", "ux-review", "--input", "prior=[]", "--answer", good, "--json"]);
    assert!(text(&out).contains("Post two issues."), "{}", text(&out));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_type_import_needs_the_program_as_a_dependency() {
    let home = sandbox("deps", IMPORTS, r#"{"name": "ux-review"}"#);
    let out = rein(&home, &["check", home.join("ux-review").to_str().unwrap()]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("program `review-handler` is not a dependency of `ux-review`"), "{}", text(&out));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_function_path_inside_a_program_stays_an_error() {
    let imports = "import { Findings } from \"review-handler/findings.schema\";\nimport { main as fix } from \"review-handler/ci/fix\";\n\n";
    let home = sandbox("fn", imports, DEPENDS);
    let out = rein(&home, &["check", home.join("ux-review").to_str().unwrap()]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("`\"review-handler/ci/fix\"` names a function inside a program"), "{}", text(&out));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_missing_type_file_names_the_program() {
    let imports = "import { Findings } from \"review-handler/gone.schema\";\nimport { Message } from \"review-handler/message.struct\";\n\n";
    let home = sandbox("gone", imports, DEPENDS);
    let out = rein(&home, &["check", home.join("ux-review").to_str().unwrap()]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("program `review-handler` has no type `review-handler/gone.schema`"), "{}", text(&out));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_missing_shared_struct_names_the_program() {
    let imports = "import { Findings } from \"review-handler/findings.schema\";\nimport { Message } from \"review-handler/gone.struct\";\n\n";
    let home = sandbox("gone_struct", imports, DEPENDS);
    let out = rein(&home, &["check", home.join("ux-review").to_str().unwrap()]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("program `review-handler` has no type `review-handler/gone.struct`"), "{}", text(&out));
    fs::remove_dir_all(&home).unwrap();
}
