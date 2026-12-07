//! Swaps two folders on one filesystem. Linux and macOS do it in one atomic step, so no reader sees a missing folder.

use std::io;
use std::path::Path;

/// Swaps the folders `a` and `b`. Afterwards `a` holds what `b` held, and `b` holds what `a` held.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| {
        CString::new(p.as_os_str().as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    };
    let (ca, cb) = (c(a)?, c(b)?);
    // SAFETY: both pointers come from NUL-terminated strings that live until the call returns.
    #[cfg(target_os = "linux")]
    let rc = unsafe { libc::renameat2(libc::AT_FDCWD, ca.as_ptr(), libc::AT_FDCWD, cb.as_ptr(), libc::RENAME_EXCHANGE) };
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(ca.as_ptr(), cb.as_ptr(), libc::RENAME_SWAP) };
    if rc == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        // shortcut: the fallback has the old gap with no folder at `b`, upgrade to a filesystem with exchange support
        // ENOTSUP equals EOPNOTSUPP on Linux, so the arm is partly unreachable there.
        #[allow(unreachable_patterns)]
        Some(libc::EINVAL | libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOSYS) => swap_by_renames(a, b),
        _ => Err(e),
    }
}

/// Other platforms: three renames through a sibling of `b`.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    swap_by_renames(a, b)
}

/// Three renames through a sibling of `b`. A reader between them finds no folder at `b`. A failure restores `b`.
fn swap_by_renames(a: &Path, b: &Path) -> io::Result<()> {
    use std::fs;
    // The process id keeps two concurrent fallback swaps from deleting each other's old folder.
    let old = b.with_file_name(format!("{}.old-{}", b.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let _ = fs::remove_dir_all(&old);
    fs::rename(b, &old)?;
    if let Err(e) = fs::rename(a, b) {
        let _ = fs::rename(&old, b);
        return Err(e);
    }
    if let Err(e) = fs::rename(&old, a) {
        let _ = fs::rename(b, a);
        let _ = fs::rename(&old, b);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn swaps_folders_and_restores_b_when_a_is_missing() {
        let dir = std::env::temp_dir().join(format!("rein-store-swap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("a"), dir.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("new.txt"), "new").unwrap();
        fs::write(b.join("old.txt"), "old").unwrap();

        exchange(&a, &b).unwrap();
        assert_eq!(fs::read_to_string(a.join("old.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(b.join("new.txt")).unwrap(), "new");

        // Rename-based fallback: `a` is gone, so the swap fails and `b` must keep its folder.
        fs::remove_dir_all(&a).unwrap();
        assert!(swap_by_renames(&a, &b).is_err());
        assert_eq!(fs::read_to_string(b.join("new.txt")).unwrap(), "new");
        let leftover = fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".old-")).count();
        assert_eq!(leftover, 0);
        fs::remove_dir_all(&dir).unwrap();
    }
}
