// A user-facing Character installer, from a ZIP or folder, inside the Character tab.
// The Rust commands own all filesystem paths and validation; the webview never
// receives read/write access to arbitrary files.

function importMessage(name) {
  return `${name} 已安装。重启 Fidget 后即可使用。`;
}

function removeMessage(name) {
  return `已移除 Fidget 中的 ${name} 副本。重启 Fidget 后角色菜单会更新。`;
}

export function mountCharacterImports(panel) {
  const section = panel.querySelector(".set-section");
  if (!section) return;

  const wrap = document.createElement("div");
  wrap.className = "set-character-imports";
  const heading = document.createElement("h3");
  heading.textContent = "导入的角色";
  const intro = document.createElement("p");
  intro.className = "set-help";
  intro.textContent = "从 ZIP 文件或文件夹添加角色。";
  const warning = document.createElement("p");
  warning.className = "set-notice set-caution";
  warning.textContent = "角色包含 AI 会读取的个性设定。只导入你信任的人提供的角色。";
  const importButton = document.createElement("button");
  importButton.type = "button";
  importButton.textContent = "从 ZIP 导入";
  const folderButton = document.createElement("button");
  folderButton.type = "button";
  folderButton.textContent = "从文件夹导入";
  // .set-controls gives them the same size as every other Settings button.
  const controls = document.createElement("div");
  controls.className = "set-controls";
  controls.append(importButton, folderButton);
  const message = document.createElement("p");
  message.className = "set-status";
  message.setAttribute("role", "status");
  message.setAttribute("aria-live", "polite");
  const list = document.createElement("ul");
  list.className = "set-list";
  wrap.append(heading, intro, controls, warning, message, list);
  section.append(wrap);

  const busy = (on) => {
    importButton.disabled = on;
    folderButton.disabled = on;
  };
  // The Shell returns bare errors; this is the one place that labels them.
  const showError = (error) => {
    const detail = typeof error === "string" ? error : (error?.message || String(error));
    message.textContent = `导入角色：${detail}`;
  };

  async function refresh() {
    try {
      const characters = await window.__TAURI_INTERNALS__.invoke("character_import_list");
      if (!wrap.isConnected) return;
      list.replaceChildren();
      if (characters.length === 0) {
        const empty = document.createElement("li");
        empty.textContent = "还没有导入的角色。";
        list.append(empty);
      }
      for (const character of characters) {
        const item = document.createElement("li");
        const label = document.createElement("span");
        label.textContent = character.name;
        const remove = document.createElement("button");
        remove.type = "button";
        remove.textContent = "移除";
        remove.disabled = !character.removable;
        if (!character.removable) remove.title = "已选中或正在运行；请先切换角色并重启 Fidget";
        remove.addEventListener("click", async () => {
          remove.disabled = true;
          try {
            await window.__TAURI_INTERNALS__.invoke("character_import_remove", { id: character.id });
            message.textContent = removeMessage(character.name);
          } catch (error) {
            showError(error);
          }
          await refresh();
        });
        item.append(label, remove);
        list.append(item);
      }
    } catch (error) {
      if (wrap.isConnected) showError(error);
    }
  }

  // Each caller names its command literally, so the invoke check can see it.
  const runImport = async (pick) => {
    busy(true);
    try {
      const name = await pick();
      if (name) {
        message.textContent = importMessage(name);
        await refresh();
      }
    } catch (error) {
      showError(error);
    } finally {
      busy(false);
    }
  };
  importButton.addEventListener("click", () =>
    runImport(() => window.__TAURI_INTERNALS__.invoke("character_import_zip")));
  folderButton.addEventListener("click", () =>
    runImport(() => window.__TAURI_INTERNALS__.invoke("character_import_folder")));
  refresh();
}
