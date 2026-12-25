//! Perception requests handed to the Muse adapter through the data folder.
//!
//! The app only drops a request file; the adapter (another process) watches
//! for `perception-inbox-*.json`, acts on it, and owns everything after —
//! screenshots, the chat turn, and the bubble. One file per request, named
//! uniquely so two requests never overwrite each other, written to a `.tmp`
//! sibling and renamed into place so the watcher never reads a half-written
//! file. UTF-8 without a BOM, because the reader is not ours to teach.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Distinguishes requests written inside one clock tick; the pid and the
/// timestamp distinguish them across processes and restarts.
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Ask the adapter to look at the screen once, right now.
pub fn request_peek_now() -> io::Result<PathBuf> {
    write_inbox(
        &fidget_core::paths::data_dir(),
        &serde_json::json!({ "kind": "peek_now" }),
    )
}

/// Hand the adapter files the user dropped on the sprite.
pub fn request_drop(paths: &[PathBuf]) -> io::Result<PathBuf> {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    write_inbox(
        &fidget_core::paths::data_dir(),
        &serde_json::json!({ "kind": "drop", "paths": paths }),
    )
}

/// Write one request into `dir` atomically and answer with where it landed.
fn write_inbox(dir: &Path, request: &serde_json::Value) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let suffix = format!(
        "{}-{nanos}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let landed = dir.join(format!("perception-inbox-{suffix}.json"));
    let staging = dir.join(format!("perception-inbox-{suffix}.json.tmp"));
    let text = serde_json::to_string(request)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    fs::write(&staging, text)?;
    fs::rename(&staging, &landed)?;
    Ok(landed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inbox_files(dir: &Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        files
    }

    #[test]
    fn a_peek_request_lands_as_one_inbox_file_and_no_staging() {
        let dir = tempfile::tempdir().unwrap();
        let landed = write_inbox(dir.path(), &serde_json::json!({ "kind": "peek_now" })).unwrap();

        assert_eq!(inbox_files(dir.path()), [landed.clone()]);
        let name = landed.file_name().unwrap().to_string_lossy();
        assert!(
            name.starts_with("perception-inbox-") && name.ends_with(".json"),
            "{name}"
        );
        let bytes = fs::read(&landed).unwrap();
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "no BOM");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({ "kind": "peek_now" })
        );
    }

    #[test]
    fn a_drop_request_carries_every_path_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec![
            PathBuf::from(r"C:\Users\wenjie\Pictures\截图 1.png"),
            PathBuf::from(r"D:\Qieziii\downloads\a.jpg"),
        ];
        let landed = write_inbox(
            dir.path(),
            &serde_json::json!({
                "kind": "drop",
                "paths": paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            }),
        )
        .unwrap();

        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&landed).unwrap()).unwrap();
        assert_eq!(value["kind"], "drop");
        assert_eq!(
            value["paths"],
            serde_json::json!([
                r"C:\Users\wenjie\Pictures\截图 1.png",
                r"D:\Qieziii\downloads\a.jpg"
            ])
        );
    }

    #[test]
    fn back_to_back_requests_never_share_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let first = write_inbox(dir.path(), &serde_json::json!({ "kind": "peek_now" })).unwrap();
        let second = write_inbox(dir.path(), &serde_json::json!({ "kind": "peek_now" })).unwrap();

        assert_ne!(first, second);
        assert_eq!(inbox_files(dir.path()).len(), 2);
    }
}
