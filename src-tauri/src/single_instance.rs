//! One overlay per data folder. A second launch (double-click, the
//! scheduled task firing again, a deploy script) used to start a second
//! Director/perception pair against the same settings file: proactive
//! wakes and peeks doubled, app-open cooldowns raced, and the stale
//! instance's next settings save overwrote fields it had never loaded.
//! The guard is a Windows named mutex keyed by the data folder, so a
//! portable copy with its own `FIDGET_DATA_DIR` still runs beside the
//! installed one, and the OS releases it when the process dies however
//! it dies. Subcommands (`--muse-acp`, `--mcp-stdio`, `--version`,
//! probes) return before this is taken, so the adapter child the app
//! itself spawns is never blocked.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;

/// The mutex name for one data folder. Windows paths are
/// case-insensitive and separator-flexible, so both spellings of the
/// same folder must land on the same name.
pub fn lock_name(data_dir: &Path) -> String {
    let mut key = data_dir.to_string_lossy().replace('/', "\\");
    while key.len() > 3 && key.ends_with('\\') {
        key.pop();
    }
    let mut hasher = DefaultHasher::new();
    key.to_lowercase().hash(&mut hasher);
    format!("Local\\FidgetSingleInstance-{:016x}", hasher.finish())
}

/// Held for the life of the process; dropping it releases the lock.
pub struct Guard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

/// `Some(guard)` when this process is the one instance for
/// `data_dir`, `None` when another instance already holds it. A
/// failure to create the mutex at all fails open: a pet that will not
/// start is worse than the double-launch this prevents.
pub fn acquire(data_dir: &Path) -> Option<Guard> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let name: Vec<u16> = lock_name(data_dir)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `name` is a NUL-terminated wide string that outlives
        // the call; null attributes and no initial ownership.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Some(Guard { handle });
        }
        // SAFETY: reads this thread's last-error, set by CreateMutexW.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: a valid handle this process owns a reference to.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
            return None;
        }
        Some(Guard { handle })
    }
    #[cfg(not(windows))]
    {
        let _ = data_dir;
        Some(Guard {})
    }
}

#[cfg(windows)]
impl Drop for Guard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: created by `acquire`, closed exactly once here.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_folder_spellings_share_a_name() {
        let a = lock_name(Path::new(r"D:\Qieziii\Tools\fidget\data"));
        let b = lock_name(Path::new("d:/qieziii/tools/fidget/data/"));
        assert_eq!(a, b);
    }

    #[test]
    fn different_folders_get_different_names() {
        let a = lock_name(Path::new(r"D:\Qieziii\Tools\fidget\data"));
        let b = lock_name(Path::new(r"C:\Users\someone\AppData\Roaming\fidget"));
        assert_ne!(a, b);
        assert!(a.starts_with("Local\\FidgetSingleInstance-"));
    }
}
