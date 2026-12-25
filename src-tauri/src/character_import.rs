//! Import Characters from a ZIP or folder into Fidget's own imports folder, and
//! remove them from there. Both are read by the same loader as discovery, and
//! neither source is ever written or deleted.
//!
//! Packaging and validation happen on a worker; the native file chooser uses
//! the non-blocking dialog API so it cannot stall Fidget's desktop companion.

use std::path::Path;

use serde::Serialize;
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

use crate::package;
use crate::SettingsState;

#[derive(Serialize)]
pub struct ImportedCharacter {
    pub id: String,
    pub name: String,
    pub removable: bool,
}

/// Only Fidget's own copies in imported-characters, each removable unless it is
/// selected or running. Hand-placed and bundled packages never appear here.
#[tauri::command]
pub async fn character_import_list(
    app: tauri::AppHandle,
) -> Result<Vec<ImportedCharacter>, String> {
    tauri::async_runtime::spawn_blocking(move || imported_characters(&app))
        .await
        .map_err(|error| error.to_string())?
}

fn imported_characters(app: &tauri::AppHandle) -> Result<Vec<ImportedCharacter>, String> {
    let state = app.try_state::<SettingsState>().ok_or("Fidget 仍在启动")?;
    let selected = state
        .settings
        .lock()
        .map_err(|_| "设置不可用")?
        .character
        .clone();
    let in_use: Vec<String> = state
        .instances
        .lock()
        .map_err(|_| "实例不可用")?
        .iter()
        .map(|instance| instance.character.clone())
        .collect();
    Ok(list_imports(&selected, &in_use))
}

/// Kept apart from the app state so a test can check which folder the list reads.
fn list_imports(selected: &str, in_use: &[String]) -> Vec<ImportedCharacter> {
    package::imports(&package::imported_characters_dir())
        .into_iter()
        .map(|(id, character)| ImportedCharacter {
            id,
            removable: selected != character.name && !in_use.contains(&character.name),
            name: character.name,
        })
        .collect()
}

/// Import from a native picker. Cancel is not an error. No JS-supplied path is
/// accepted, and the source archive stays untouched.
#[tauri::command]
pub async fn character_import_zip(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("Fidget 角色 ZIP", &["zip"])
        .pick_file(move |path| {
            let _ = sender.send(path);
        });

    let chosen = receiver.await.map_err(|_| "文件选择器没有返回")?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let source = chosen.into_path().map_err(|error| error.to_string())?;
    let name = tauri::async_runtime::spawn_blocking(move || install(&app, &source))
        .await
        .map_err(|error| error.to_string())??;
    Ok(Some(name))
}

/// Import a folder laid out like a Character ZIP, from a native folder picker.
#[tauri::command]
pub async fn character_import_folder(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |path| {
        let _ = sender.send(path);
    });

    let chosen = receiver.await.map_err(|_| "文件夹选择器没有返回")?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let source = chosen.into_path().map_err(|error| error.to_string())?;
    let name = tauri::async_runtime::spawn_blocking(move || install(&app, &source))
        .await
        .map_err(|error| error.to_string())??;
    Ok(Some(name))
}

fn install(app: &tauri::AppHandle, source: &Path) -> Result<String, String> {
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|dir| dir.join("characters"));
    let installed = package::installed(&package::search_paths(bundled));
    package::import_package(&package::imported_characters_dir(), &installed, source)
}

/// Refuse to uninstall a selected or running Character, and never take a path
/// from the webview. The package ID is a restricted file stem, not a filename.
#[tauri::command]
pub async fn character_import_remove(app: tauri::AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || forget_import(&app, &id))
        .await
        .map_err(|error| error.to_string())?
}

/// Deletes only Fidget's managed copy in the imports folder, never the user's source ZIP or folder.
fn forget_import(app: &tauri::AppHandle, id: &str) -> Result<(), String> {
    let state = app.try_state::<SettingsState>().ok_or("Fidget 仍在启动")?;
    package::forget_import(&package::imported_characters_dir(), id, |name| {
        let selected = state.settings.lock().map_err(|_| "设置不可用")?.character == name;
        let running = state
            .instances
            .lock()
            .map_err(|_| "实例不可用")?
            .iter()
            .any(|instance| instance.character == name);
        if selected || running {
            return Err(format!(
                "{name} 已被选中或正在运行。请先切换到另一个角色并重启 Fidget。"
            ));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;

    use super::*;

    /// Set in the child process, which owns `FIDGET_DATA_DIR` alone.
    const CHILD: &str = "FIDGET_TEST_IMPORT_LIST_CHILD";

    fn bundled(id: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../characters")
            .join(id)
    }

    /// Settings lists Fidget's imports, never a package the user put in the
    /// characters folder by hand. Re-runs itself with its own data dir, since
    /// other tests read `FIDGET_DATA_DIR`.
    #[test]
    fn settings_lists_only_fidgets_imports() {
        if std::env::var_os(CHILD).is_none() {
            let data =
                std::env::temp_dir().join(format!("fidget-import-list-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&data);
            let output = Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "character_import::tests::settings_lists_only_fidgets_imports",
                    "--exact",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("FIDGET_DATA_DIR", &data)
                .output()
                .expect("the child test starts");
            let _ = std::fs::remove_dir_all(&data);
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        package::import_package(&package::imported_characters_dir(), &[], &bundled("bmo"))
            .expect("BMO imports");
        package::import_package(&package::user_characters_dir(), &[], &bundled("tux"))
            .expect("Tux is placed by hand");

        let names: Vec<String> = list_imports("", &[]).into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["BMO"]);
    }
}
