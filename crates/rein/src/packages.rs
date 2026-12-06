//! Program packages: `rein install`, `rein uninstall` and `rein update`. Each passes its arguments to pnpm, in the npm
//! folder of the scope. `-g` or `--global` picks the user programs folder and is not passed on. Without it, the
//! folder is the repo's `rein/npm/`. The npm folder and its `package.json` are made on first use.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use rein_core::flows::{NPM_DIR, PACKAGE};

use crate::scopes;

const FAILED: u8 = 1;

/// The pnpm lock file. A staged store copies it, so pnpm keeps the versions the live store has.
const LOCK_FILE: &str = "pnpm-lock.yaml";

/// The project manifest. It is private, so `npm publish` refuses it. pnpm adds the dependencies.
const PROJECT_MANIFEST: &str = "{\n  \"name\": \"rein-programs\",\n  \"private\": true\n}\n";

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

/// A new folder beside `live` with a copy of its manifest and lock file. pnpm relinks only the copy. `node_modules` is
/// left out: its links point into the live folder's pnpm store and would not be copied correctly.
fn stage(live: &Path) -> Result<PathBuf, String> {
    let staging = live.with_file_name(format!("{NPM_DIR}.staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| format!("cannot create {}: {e}", staging.display()))?;
    for name in [PACKAGE, LOCK_FILE] {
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

/// Puts the staged store in place of `live`. Two renames on one filesystem: the live folder moves aside, then the
/// staged folder takes its name. If the second rename fails, the live folder moves back.
/// shortcut: a reader between the two renames finds no store for microseconds; upgrade to an exchange (renameat2
/// RENAME_EXCHANGE, or renamex_np RENAME_SWAP) if that gap ever shows up.
fn swap(staging: &Path, live: &Path) -> Result<(), String> {
    let old = live.with_file_name(format!("{NPM_DIR}.old-{}", std::process::id()));
    let _ = fs::remove_dir_all(&old);
    if let Err(e) = fs::rename(live, &old) {
        let _ = fs::remove_dir_all(staging);
        return Err(format!("cannot move {} aside: {e}", live.display()));
    }
    if let Err(e) = fs::rename(staging, live) {
        let _ = fs::rename(&old, live);
        let _ = fs::remove_dir_all(staging);
        return Err(format!("cannot put the new store in {}: {e}", live.display()));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

fn is_global(arg: &str) -> bool {
    arg == "-g" || arg == "--global"
}

/// `<user programs folder>/npm/` for `-g`, else `<project rein folder>/npm/`. Both are created with their
/// `package.json` when missing.
fn npm_dir(global: bool) -> Result<PathBuf, String> {
    let base = if global {
        scopes::user_dir().ok_or("no user programs folder; set HOME or REIN_HOME")?
    } else {
        let cwd = env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?;
        scopes::project_rein_dir(&cwd)?
    };
    let dir = base.join(NPM_DIR);
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let manifest = dir.join(PACKAGE);
    if !manifest.exists() {
        write_manifest(&manifest)?;
    }
    Ok(dir)
}

fn write_manifest(path: &Path) -> Result<(), String> {
    fs::write(path, PROJECT_MANIFEST).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn fail(message: &str) -> u8 {
    eprintln!("error: {message}");
    FAILED
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("rein-packages-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stage_copies_manifest_and_lock_but_not_node_modules() {
        let base = temp("stage");
        let live = base.join(NPM_DIR);
        fs::create_dir_all(live.join("node_modules")).unwrap();
        fs::write(live.join(PACKAGE), "{}").unwrap();
        fs::write(live.join(LOCK_FILE), "lock").unwrap();
        let staging = stage(&live).unwrap();
        assert_eq!(fs::read_to_string(staging.join(LOCK_FILE)).unwrap(), "lock");
        assert!(staging.join(PACKAGE).is_file());
        assert!(!staging.join("node_modules").exists());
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
}
