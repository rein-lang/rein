//! Runs the built `rein migrate timeouts` on an inline program with no `@timeout`. The program gets `@timeout(0)` above
//! its `export`, the warning goes, and a second run changes nothing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const PLAIN: &str = "/** Hi. */\nexport default function main() {\n  return `hi`;\n}\n";

fn rein(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("rein-timeouts-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn migrate_timeouts_adds_timeout_zero_once_and_clears_the_warning() {
    let root = temp_dir("once");
    fs::write(root.join("main.rein"), PLAIN).unwrap();
    let dir = root.to_str().unwrap();

    // Before: the check fails because `main` has no `@timeout`.
    let before = rein(&["check", dir], &root);
    assert_eq!(before.status.code(), Some(1));
    assert!(text(&before.stdout).contains("has no `@timeout`") || text(&before.stderr).contains("has no `@timeout`"));

    // `--check` lists the file and fails, and changes nothing.
    let check = rein(&["migrate", "timeouts", "--check", dir], &root);
    assert_eq!(check.status.code(), Some(1));
    assert_eq!(fs::read_to_string(root.join("main.rein")).unwrap(), PLAIN);

    let out = rein(&["migrate", "timeouts", dir], &root);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("1 files changed"), "{}", text(&out.stdout));
    let migrated = "/** Hi. */\n@timeout(0)\nexport default function main() {\n  return `hi`;\n}\n";
    assert_eq!(fs::read_to_string(root.join("main.rein")).unwrap(), migrated);

    // The warning is gone.
    let after = rein(&["check", dir], &root);
    let shown = format!("{}{}", text(&after.stdout), text(&after.stderr));
    assert!(!shown.contains("has no `@timeout`"), "{shown}");

    // A second run changes nothing.
    let again = rein(&["migrate", "timeouts", dir], &root);
    assert_eq!(again.status.code(), Some(0));
    assert!(text(&again.stdout).contains("0 files changed"), "{}", text(&again.stdout));
    assert_eq!(fs::read_to_string(root.join("main.rein")).unwrap(), migrated);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn migrate_timeouts_changes_the_manifest_entry_not_main() {
    let root = temp_dir("entry");
    fs::write(root.join("rein.json"), "{\"entry\":\"start.rein\"}\n").unwrap();
    fs::write(root.join("start.rein"), PLAIN).unwrap();
    fs::write(root.join("main.rein"), PLAIN).unwrap();
    let dir = root.to_str().unwrap();

    let out = rein(&["migrate", "timeouts", dir], &root);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let migrated = "/** Hi. */\n@timeout(0)\nexport default function main() {\n  return `hi`;\n}\n";
    assert_eq!(fs::read_to_string(root.join("start.rein")).unwrap(), migrated);
    assert_eq!(fs::read_to_string(root.join("main.rein")).unwrap(), PLAIN);
    fs::remove_dir_all(&root).unwrap();
}
