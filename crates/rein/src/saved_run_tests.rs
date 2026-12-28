use std::ffi::OsString;
use std::path::PathBuf;

use super::{dir_from, file, newest, value};
use rein_core::step::StepResponse;

fn os(s: &str) -> Option<OsString> {
    Some(OsString::from(s))
}

#[test]
fn the_folder_is_the_override_then_xdg_state_then_home() {
    assert_eq!(dir_from(os("/x"), os("/s"), os("/h")).unwrap(), PathBuf::from("/x"));
    assert_eq!(dir_from(None, os("/s"), os("/h")).unwrap(), PathBuf::from("/s/rein/saved-runs"));
    assert_eq!(dir_from(os(""), None, os("/h")).unwrap(), PathBuf::from("/h/.local/state/rein/saved-runs"));
}

#[test]
fn with_no_folder_at_all_the_error_names_the_override() {
    let err = dir_from(None, None, None).unwrap_err();
    assert!(err.contains("REIN_SAVED_RUNS_DIR"), "{err}");
}

#[test]
fn a_run_id_with_a_path_separator_is_refused() {
    assert!(file("../etc").is_err());
    assert!(file("run/x").is_err());
    assert!(file("").is_err());
}

#[test]
fn a_run_id_from_new_id_is_accepted() {
    let id = super::new_id();
    assert!(file(&id).is_ok(), "{id}");
}

#[test]
fn newest_compares_the_id_parts_as_numbers_and_cuts_at_the_limit() {
    // Hex ms `100` is newer than `ff`. Pid `1000` is newer than `999`. Count `10` is newer than `9`.
    // The name `run-odd` has another shape, so it is the oldest.
    let shuffled = ["run-ff-999-9", "run-100-1000-10", "run-odd", "run-100-999-9", "run-ff-1000-10", "run-100-1000-9", "run-ff-1000-9"];
    let runs: Vec<String> = shuffled.iter().map(ToString::to_string).collect();
    let all = [
        "run-100-1000-10",
        "run-100-1000-9",
        "run-100-999-9",
        "run-ff-1000-10",
        "run-ff-1000-9",
        "run-ff-999-9",
        "run-odd",
    ];
    assert_eq!(newest(runs.clone(), 100), all);
    assert_eq!(newest(runs, 2), ["run-100-1000-10", "run-100-1000-9"]);
}

#[test]
fn an_error_step_leaves_out_answers_and_trace_by_default() {
    let step = rein_core::step::invalid_request("bad");
    let small = value(Some("r"), &step, false);
    assert_eq!(small["kind"], "error", "{small}");
    assert!(small.get("answers").is_none() && small.get("trace").is_none(), "{small}");
}

#[test]
fn value_leaves_out_answers_and_trace_unless_verbose() {
    let step: StepResponse = serde_json::from_value(serde_json::json!({
        "kind": "done", "version": 1, "instruction": "x", "answers": {"a": "b"}, "trace": ["main"]
    }))
    .unwrap();
    let small = value(Some("r"), &step, false);
    assert!(small.get("answers").is_none() && small.get("trace").is_none(), "{small}");
    assert_eq!(small["run"], "r");
    let full = value(Some("r"), &step, true);
    assert!(full["answers"].is_object() && full["trace"].is_array(), "{full}");
}

#[cfg(unix)]
#[test]
fn the_folder_and_file_are_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("rein-modes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let folder = base.join("saved");
    super::make_folder(&folder).unwrap();
    let path = folder.join("f.json");
    super::open_private(&path).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&folder), mode(&path)), (0o700, 0o600));
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_full_disk_is_retried_once_then_the_save_succeeds() {
    use std::io::{Error, ErrorKind};
    let mut calls = 0;
    let out = super::retry_once_if_full(|| {
        calls += 1;
        if calls == 1 { Err(Error::from(ErrorKind::StorageFull)) } else { Ok(()) }
    });
    assert!(out.is_ok());
    assert_eq!(calls, 2);
}

#[test]
fn a_full_disk_on_the_retry_is_the_error_and_other_errors_are_not_retried() {
    use std::io::{Error, ErrorKind};
    let mut calls = 0;
    let out: std::io::Result<()> = super::retry_once_if_full(|| {
        calls += 1;
        Err(Error::from(ErrorKind::StorageFull))
    });
    assert_eq!(out.unwrap_err().kind(), ErrorKind::StorageFull);
    assert_eq!(calls, 2);

    let mut other = 0;
    let out: std::io::Result<()> = super::retry_once_if_full(|| {
        other += 1;
        Err(Error::from(ErrorKind::PermissionDenied))
    });
    assert!(out.is_err());
    assert_eq!(other, 1);
}

#[test]
fn a_failed_save_leaves_no_temp_file_behind() {
    let base = std::env::temp_dir().join(format!("rein-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let folder = base.join("saved");
    super::make_folder(&folder).unwrap();
    // A non-empty directory where the run file goes makes the rename fail.
    let target = folder.join("r.json");
    std::fs::create_dir_all(target.join("blocker")).unwrap();
    let failed = super::save_once(&folder, "r", "{}", &target).is_err();
    let leftovers = std::fs::read_dir(&folder).unwrap().count();
    std::fs::remove_dir_all(&base).unwrap();
    assert!(failed);
    assert_eq!(leftovers, 1, "only the blocking directory should remain");
}

#[cfg(unix)]
#[test]
fn a_failed_save_keeps_the_last_saved_state() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("rein-keep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let folder = base.join("saved");
    super::make_folder(&folder).unwrap();
    let target = folder.join("r.json");
    std::fs::write(&target, "last state").unwrap();
    // A read-only folder makes the temp file fail to open, so the save fails before the rename.
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let failed = super::save_once(&folder, "r", "new state", &target).is_err();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let kept = std::fs::read_to_string(&target).unwrap();
    std::fs::remove_dir_all(&base).unwrap();
    assert!(failed, "a read-only folder must fail the save (not run as root)");
    assert_eq!(kept, "last state");
}
