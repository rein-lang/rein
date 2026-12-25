//! Detects that the running executable was replaced or deleted on disk (for example by `cargo install`).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What identifies one build of the executable on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    /// Unix inode: an install renames a new file over the old one, so it changes. Always 0 elsewhere.
    inode: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Stamp> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Stamp { len: meta.len(), modified: meta.modified().ok(), inode })
    }
}

/// Remembers the executable as it was at start.
pub struct Watch {
    path: PathBuf,
    start: Stamp,
}

impl Watch {
    /// None when the executable path or its metadata cannot be read: then nothing can be compared.
    pub fn new() -> Option<Watch> {
        let path = std::env::current_exe().ok()?;
        let start = Stamp::of(&path)?;
        Some(Watch { path, start })
    }

    /// True when the file at the start path is gone or is a different build.
    pub fn replaced(&self) -> bool {
        changed(&self.start, Stamp::of(&self.path).as_ref())
    }
}

fn changed(recorded: &Stamp, current: Option<&Stamp>) -> bool {
    current != Some(recorded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_replaced_and_deleted_file() {
        let dir = std::env::temp_dir().join(format!("rein-stale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("rein");
        std::fs::write(&exe, "old build").unwrap();
        let start = Stamp::of(&exe).unwrap();
        assert!(!changed(&start, Stamp::of(&exe).as_ref()));

        let new = dir.join("rein.new");
        std::fs::write(&new, "a newer, longer build").unwrap();
        std::fs::rename(&new, &exe).unwrap();
        assert!(changed(&start, Stamp::of(&exe).as_ref()));

        std::fs::remove_file(&exe).unwrap();
        assert!(changed(&start, Stamp::of(&exe).as_ref()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
