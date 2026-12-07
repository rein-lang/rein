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
    let (a, b) = (c(a)?, c(b)?);
    // SAFETY: both pointers come from NUL-terminated strings that live until the call returns.
    #[cfg(target_os = "linux")]
    let rc = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE) };
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Other platforms: three renames through a sibling of `b`. A reader between them finds no folder at `b`.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    use std::fs;
    let old = b.with_extension("old-swap");
    let _ = fs::remove_dir_all(&old);
    fs::rename(b, &old)?;
    if let Err(e) = fs::rename(a, b) {
        let _ = fs::rename(&old, b);
        return Err(e);
    }
    fs::rename(&old, a)
}
