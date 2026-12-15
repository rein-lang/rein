//! `rein migrate imports`: changes every file of a project to named imports. The rewrite is in
//! `rein_core::migrate_imports`; this file reads and writes the project and prints the result.

use std::fs;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use rein_core::diagnostic::line_col;
use rein_core::migrate_imports::migrate_text;
use rein_core::migrate_timeout;
use rein_core::project::{Project, ENTRY};

use crate::scopes;

const OK: u8 = 0;
const FAILED: u8 = 1;

#[derive(Subcommand)]
pub enum MigrateCommand {
    /// Change every `@` reference and default import of the project to a named import. Changes every file.
    Imports {
        /// Project directory or .rein file. Default: the current project.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Change nothing. List the files that would change, and exit 1 if there are any.
        #[arg(long)]
        check: bool,
    },
    /// Add `@timeout(0)` above `main` in each program that has no `@timeout`. `0` keeps the program without a limit.
    /// Running it again changes nothing.
    Timeouts {
        /// Project directory or .rein file. Default: the current project.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Change nothing. List the files that would change, and exit 1 if there are any.
        #[arg(long)]
        check: bool,
    },
}

pub fn run(command: MigrateCommand) -> u8 {
    match command {
        MigrateCommand::Imports { path, check } => imports(&path, check),
        MigrateCommand::Timeouts { path, check } => timeouts(&path, check),
    }
}

/// `rein migrate timeouts`: the `main` file of each program, with `@timeout(0)` added where it has none.
fn timeouts(given: &Path, check: bool) -> u8 {
    let Some(project) = load(given) else { return FAILED };
    let changed: Vec<(PathBuf, String)> = project
        .files
        .iter()
        .filter(|(name, _)| name.as_str() == ENTRY)
        .filter_map(|(_, sf)| {
            let text = migrate_timeout::add_timeout_zero(&sf.text);
            (text != sf.text).then(|| (sf.path.clone(), text))
        })
        .collect();
    write_changes(changed, check)
}

/// Loads the project that `given` is in, or prints why it cannot.
fn load(given: &Path) -> Option<Project> {
    if !given.exists() {
        eprintln!("error: no such file or directory: {}", given.display());
        return None;
    }
    let scope = std::path::absolute(given).unwrap_or_else(|_| given.to_path_buf());
    let root = Project::find_root(&scope);
    match scopes::load_linked(&root) {
        Ok(project) => Some(project),
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", root.display());
            None
        }
    }
}

/// Prints the files that would change, with `check`. Otherwise writes each one and prints its path, then `N files changed`.
fn write_changes(changed: Vec<(PathBuf, String)>, check: bool) -> u8 {
    if check {
        for (path, _) in &changed {
            println!("{}", path.display());
        }
        return if changed.is_empty() { OK } else { FAILED };
    }
    for (path, text) in &changed {
        if let Err(e) = fs::write(path, text) {
            eprintln!("error: cannot write {}: {e}", path.display());
            return FAILED;
        }
        println!("{}", path.display());
    }
    println!("{} files changed", changed.len());
    OK
}

/// Prints one line per changed file, then `N files changed`. With `check`, prints the files that would change.
fn imports(given: &Path, check: bool) -> u8 {
    let Some(project) = load(given) else { return FAILED };
    let mut changed: Vec<(PathBuf, String)> = Vec::new();
    for (name, sf) in &project.files {
        let migration = migrate_text(&project, name, &sf.text);
        for warning in &migration.warnings {
            let (line, _) = line_col(&sf.text, warning.span.start);
            eprintln!("{}:{}: warning: {}", sf.path.display(), line + 1, warning.message);
        }
        if migration.text != sf.text {
            changed.push((sf.path.clone(), migration.text));
        }
    }
    write_changes(changed, check)
}
