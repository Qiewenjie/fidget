
// The window-names notice. Split from chat.js, which reads `window.__TAURI__`
// at import, so node can load this.
const HEADING = "窗口名称已关闭";

const BODY =
  "小家伙知道你的窗口在哪，但不知道它们是什么。在设置里打开一个开关，即可同时启用窗口标题和应用名称。";

const BUTTONS = [
  { action: "open-settings", label: "打开设置" },
  { action: "dismiss", label: "不再显示" },
];

const HIDDEN = { visible: false, heading: "", body: "", buttons: [] };

const SHOWN = { visible: true, heading: HEADING, body: BODY, buttons: BUTTONS };

function viewOf(hint) {
  return hint === "due" ? SHOWN : HIDDEN;
}

export function createNamesNotice({ act }) {
  let generation = 0;
  let hint = null;

  function receive(payload) {
    const nextHint = payload?.hint;
    const nextGen = payload?.generation;
    if (typeof nextHint !== "string" || typeof nextGen !== "number") {
      return { changed: false, view: viewOf(hint) };
    }
    if (nextGen < generation || (nextGen === generation && nextHint === hint)) {
      return { changed: false, view: viewOf(hint) };
    }

    generation = nextGen;
    const changed = nextHint !== hint;
    hint = nextHint;
    return { changed, view: viewOf(hint) };
  }

  return {
    receive,

    async press(action) {
      return receive(await act(action));
    },
  };
}
