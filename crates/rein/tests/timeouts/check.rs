//! `rein check` fails when `main` has no `@timeout`, and passes once it has `@timeout(0)`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const PLAIN: &str = "/** Hi. */\nexport default function main() {\n  return `hi`;\n}\n";
const ZERO: &str = "/** Hi. */\n@timeout(0)\nexport default function main() {\n  return `hi`;\n}\n";

fn rein(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

#[test]
fn main_without_timeout_fails_check_and_timeout_zero_passes() {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rein-timeouts-check-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let dir = root.to_str().unwrap();

    fs::write(root.join("main.rein"), PLAIN).unwrap();
    let plain = rein(&["check", dir], &root);
    assert_eq!(plain.status.code(), Some(1));
    let shown = format!("{}{}", String::from_utf8_lossy(&plain.stdout), String::from_utf8_lossy(&plain.stderr));
    assert!(shown.contains("error: `main` has no `@timeout`"), "{shown}");

    fs::write(root.join("main.rein"), ZERO).unwrap();
    let zero = rein(&["check", dir], &root);
    assert_eq!(zero.status.code(), Some(0), "{}", String::from_utf8_lossy(&zero.stdout));
    fs::remove_dir_all(&root).unwrap();
}
