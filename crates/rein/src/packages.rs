//! Program packages: `rein install`, `rein uninstall` and `rein update`. Each passes its arguments to pnpm, in the npm
//! folder of the scope. `-g` or `--global` picks the user programs folder and is not passed on. Without it, the
//! folder is the repo's `rein/npm/`. The npm folder, its `package.json` and its `.npmrc` are made on first use.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use rein_core::flows::{NPM_DIR, PACKAGE};

use crate::scopes;
use crate::store_swap;

const FAILED: u8 = 1;

/// The pnpm lock file. A staged store copies it, so pnpm keeps the versions the live store has.
const LOCK_FILE: &str = "pnpm-lock.yaml";

/// The project manifest. It is private, so `npm publish` refuses it. pnpm adds the dependencies.
const PROJECT_MANIFEST: &str = "{\n  \"name\": \"rein-programs\",\n  \"private\": true\n}\n";

/// The pnpm settings. `hoisted` makes each program a real folder at `node_modules/<name>`, not a link into the hashed
/// `.pnpm` folder. So a program's path is the same after every upgrade.
const NPM_RC: &str = "node-linker=hoisted\n";

/// The same setting for pnpm 11, which reads `nodeLinker` only from this file, not from `.npmrc`.
/// `blockExoticSubdeps: false`: a program's peers resolve to git packages the user already installed at top level, and
/// newer pnpm rejects those by default (ERR_PNPM_EXOTIC_SUBDEP). No new git source is fetched.
const PNPM_WORKSPACE: &str = "nodeLinker: hoisted\nblockExoticSubdeps: false\n";

/// The line an existing `pnpm-workspace.yaml` without the key gets, so a folder made by an older rein installs too.
const EXOTIC_LINE: &str = "blockExoticSubdeps: false\n";

/// The files a new npm folder starts with, and a staged store copies: the manifest and the settings.
const SETTINGS: [&str; 3] = [PACKAGE, ".npmrc", "pnpm-workspace.yaml"];

/// Runs `pnpm <verb> <args>` in the npm folder of the scope the arguments name. `verb` is `add`, `remove` or
/// `update`. `add` and `update` get `--ignore-scripts` first, unless the arguments already set it (for example
/// `--ignore-scripts=false`). pnpm's output goes straight to this terminal, and its exit code is ours.
/// `REIN_PNPM` names another pnpm binary.
pub fn run(verb: &str, args: &[String]) -> u8 {
    let global = args.iter().any(|a| is_global(a));
    let rest: Vec<&str> = args.iter().map(String::as_str).filter(|a| !is_global(a)).collect();
    let live = match npm_dir(global) {
        Ok(dir) => dir,
        Err(message) => return fail(&message),
    };
    // A global run works in a copy beside the live store, so programs keep reading the live one until the swap.
    let work = if global {
        match stage(&live) {
            Ok(dir) => dir,
            Err(message) => return fail(&message),
        }
    } else {
        live.clone()
    };
    let mut pnpm_args = vec![verb];
    if verb != "remove" && !rest.iter().any(|a| a.starts_with("--ignore-scripts")) {
        pnpm_args.push("--ignore-scripts");
    }
    pnpm_args.extend(rest);
    let bin = env::var("REIN_PNPM").unwrap_or_else(|_| "pnpm".to_string());
    let code = match Command::new(&bin).args(&pnpm_args).current_dir(&work).status() {
        Ok(status) => status.code().and_then(|c| u8::try_from(c).ok()).unwrap_or(FAILED),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fail("pnpm is not installed or not on PATH; install pnpm (https://pnpm.io) or set REIN_PNPM to its path")
        }
        Err(e) => fail(&format!("cannot run {bin}: {e}")),
    };
    if !global {
        return code;
    }
    if code != 0 {
        let _ = fs::remove_dir_all(&work);
        return code;
    }
    match swap(&work, &live) {
        Ok(()) => 0,
        Err(message) => fail(&message),
    }
}

/// A new folder beside `live` with a copy of its settings and lock file. pnpm relinks only the copy. `node_modules` is
/// left out: its links point into the live folder's pnpm store and would not be copied correctly.
fn stage(live: &Path) -> Result<PathBuf, String> {
    let staging = live.with_file_name(format!("{NPM_DIR}.staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| format!("cannot create {}: {e}", staging.display()))?;
    for name in SETTINGS.into_iter().chain([LOCK_FILE]) {
        let from = live.join(name);
        if from.is_file() {
            if let Err(e) = fs::copy(&from, staging.join(name)) {
                let _ = fs::remove_dir_all(&staging);
                return Err(format!("cannot copy {}: {e}", from.display()));
            }
        }
    }
    Ok(staging)
}

/// Puts the staged store in place of `live` in one atomic exchange, so no reader finds the store missing. The old
/// store then sits at the staging path and is removed. A failed exchange leaves `live` as it was.
fn swap(staging: &Path, live: &Path) -> Result<(), String> {
    let result = store_swap::exchange(staging, live);
    let _ = fs::remove_dir_all(staging);
    result.map_err(|e| format!("cannot put the new store in {}: {e}", live.display()))
}

fn is_global(arg: &str) -> bool {
    arg == "-g" || arg == "--global"
}

/// `<user programs folder>/npm/` for `-g`, else `<project rein folder>/npm/`. Both are created with their settings
/// when missing.
fn npm_dir(global: bool) -> Result<PathBuf, String> {
    let base = if global {
        scopes::user_dir().ok_or("no user programs folder; set HOME or REIN_HOME")?
    } else {
        let cwd = env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?;
        scopes::project_rein_dir(&cwd)?
    };
    let dir = base.join(NPM_DIR);
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    write_settings(&dir)?;
    Ok(dir)
}

/// Writes each settings file that is missing from `dir`. A file that exists is kept, so an edit of it stays. The one
/// change: a `pnpm-workspace.yaml` with no top-level `blockExoticSubdeps` key gets [`EXOTIC_LINE`], and rein says so.
/// shortcut: an existing settings file without the linker line keeps the hashed layout, add the line to fix it.
fn write_settings(dir: &Path) -> Result<(), String> {
    let files = [
        (PACKAGE, PROJECT_MANIFEST),
        (".npmrc", NPM_RC),
        ("pnpm-workspace.yaml", PNPM_WORKSPACE),
    ];
    for (name, text) in files {
        let path = dir.join(name);
        let text = match fs::read_to_string(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => text.to_string(),
            Err(e) => return Err(settings_error("read", &path, &e)),
            Ok(old) if name == "pnpm-workspace.yaml" && !old.lines().any(|l| l.starts_with("blockExoticSubdeps:")) => {
                let sep = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
                eprintln!("rein: added `{}` to {}, so pnpm installs peers you already installed", EXOTIC_LINE.trim(), path.display());
                format!("{old}{sep}{EXOTIC_LINE}")
            }
            Ok(_) => continue,
        };
        fs::write(&path, text).map_err(|e| settings_error("write", &path, &e))?;
    }
    Ok(())
}

/// The one message for a settings file that rein cannot read or write, with what to do next.
fn settings_error(verb: &str, path: &Path, e: &io::Error) -> String {
    format!("cannot {verb} {}: {e}; check the permissions of the file and its folder", path.display())
}

fn fail(message: &str) -> u8 {
    eprintln!("error: {message}");
    FAILED
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    fn temp(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("rein-packages-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stage_copies_settings_and_lock_but_not_node_modules() {
        let base = temp("stage");
        let live = base.join(NPM_DIR);
        fs::create_dir_all(live.join("node_modules")).unwrap();
        fs::write(live.join(PACKAGE), "{}").unwrap();
        fs::write(live.join(".npmrc"), NPM_RC).unwrap();
        fs::write(live.join("pnpm-workspace.yaml"), PNPM_WORKSPACE).unwrap();
        fs::write(live.join(LOCK_FILE), "lock").unwrap();
        let staging = stage(&live).unwrap();
        assert_eq!(fs::read_to_string(staging.join(LOCK_FILE)).unwrap(), "lock");
        assert_eq!(fs::read_to_string(staging.join(".npmrc")).unwrap(), NPM_RC);
        assert_eq!(fs::read_to_string(staging.join("pnpm-workspace.yaml")).unwrap(), PNPM_WORKSPACE);
        assert!(staging.join(PACKAGE).is_file());
        assert!(!staging.join("node_modules").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn new_npm_folder_gets_the_flat_linker_and_keeps_an_existing_settings_file() {
        let base = temp("settings");
        write_settings(&base).unwrap();
        assert_eq!(fs::read_to_string(base.join(".npmrc")).unwrap(), "node-linker=hoisted\n");
        assert_eq!(fs::read_to_string(base.join("pnpm-workspace.yaml")).unwrap(), PNPM_WORKSPACE);
        assert_eq!(fs::read_to_string(base.join(PACKAGE)).unwrap(), PROJECT_MANIFEST);
        fs::write(base.join(".npmrc"), "registry=x\n").unwrap();
        fs::write(base.join("pnpm-workspace.yaml"), "packages: []").unwrap();
        write_settings(&base).unwrap();
        assert_eq!(fs::read_to_string(base.join(".npmrc")).unwrap(), "registry=x\n");
        // An existing file keeps its lines and gets the missing key once; a set key is kept.
        let workspace = base.join("pnpm-workspace.yaml");
        assert_eq!(fs::read_to_string(&workspace).unwrap(), "packages: []\nblockExoticSubdeps: false\n");
        write_settings(&base).unwrap();
        assert_eq!(fs::read_to_string(&workspace).unwrap(), "packages: []\nblockExoticSubdeps: false\n");
        fs::write(&workspace, "blockExoticSubdeps: true\n").unwrap();
        write_settings(&base).unwrap();
        assert_eq!(fs::read_to_string(&workspace).unwrap(), "blockExoticSubdeps: true\n");
        // A nested key is not the top-level one.
        fs::write(&workspace, "x:\n  blockExoticSubdeps: true\n").unwrap();
        write_settings(&base).unwrap();
        assert_eq!(fs::read_to_string(&workspace).unwrap(), "x:\n  blockExoticSubdeps: true\nblockExoticSubdeps: false\n");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn swap_replaces_the_live_store_and_leaves_no_old_folder() {
        let base = temp("swap");
        let live = base.join(NPM_DIR);
        fs::create_dir_all(&live).unwrap();
        fs::write(live.join("marker"), "old").unwrap();
        let staging = base.join("npm.staging-test");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("marker"), "new").unwrap();
        swap(&staging, &live).unwrap();
        assert_eq!(fs::read_to_string(live.join("marker")).unwrap(), "new");
        assert!(!staging.exists());
        let leftovers: Vec<_> = fs::read_dir(&base).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_reader_always_finds_a_complete_store_while_swaps_run() {
        let base = temp("concurrent");
        let live = base.join(NPM_DIR);
        fs::create_dir_all(&live).unwrap();
        fs::write(live.join("marker"), "gen-0").unwrap();
        let done = AtomicBool::new(false);
        thread::scope(|s| {
            s.spawn(|| {
                let swapped = (1..=500).try_for_each(|n| {
                    let staging = base.join("npm.staging-test");
                    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
                    fs::write(staging.join("marker"), format!("gen-{n}")).map_err(|e| e.to_string())?;
                    swap(&staging, &live)
                });
                done.store(true, Ordering::SeqCst);
                swapped.unwrap();
            });
            while !done.load(Ordering::SeqCst) {
                match fs::read_to_string(live.join("marker")) {
                    Ok(marker) => assert!(marker.starts_with("gen-"), "{marker:?}"),
                    Err(e) => panic!("no complete store while swapping: {e}"),
                }
            }
        });
        let _ = fs::remove_dir_all(&base);
    }
}
