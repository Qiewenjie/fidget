
// Connect-landing copy and the ready gate. One module so `attached` and the
// composer cannot disagree about whether a named Harness can answer.
const DISPLAY_NAMES = {
  claude: "Claude Code",
  codex: "Codex",
  copilot: "GitHub Copilot",
  "cursor-agent": "Cursor",
  goose: "Goose",
  grok: "Grok",
  opencode: "OpenCode",
  hermes: "Hermes",
  pi: "Pi",
  antigravity: "Antigravity",
  muse: "Muse",
};

// Harnesses with no login command to run. Their buttons are the only way in.
const BUTTONS_ONLY = new Set(["antigravity"]);

export function harnessDisplayName(opening) {
  const key = opening?.harness_name || opening?.harness?.name;
  return DISPLAY_NAMES[key] || key || "Harness";
}

// No login means no actions, even if `sign_in` is still on the opening.
// `kind` is not a button. The shell already decided which methods exist.
export function loginPresentation(opening) {
  if (!opening?.configured || !opening.enabled || !opening.login) {
    return { command: null, actions: [] };
  }
  const raw = Array.isArray(opening.sign_in) ? opening.sign_in : [];
  const actions = [];
  for (const item of raw) {
    if (!item || typeof item.id !== "string" || item.id === "") {
      continue;
    }
    if (typeof item.label !== "string" || item.label === "") {
      continue;
    }
    actions.push({ id: item.id, label: item.label });
  }
  return { command: opening.login, actions };
}

// Configured is not ready. A named Harness whose child never came up, or
// whose launcher is missing, must not enable Ask. HTTP Completer mode has
// no harness object. Initializing gates too, because turns would fail.
export function canAnswer(opening) {
  if (!opening?.configured || !opening.enabled || opening.login) {
    return false;
  }
  const harness = opening.harness;
  if (!harness) {
    return true;
  }
  return harness.alive && !harness.missing && !harness.unhealthy && !harness.initializing;
}

export function composerPlaceholder(opening) {
  if (canAnswer(opening)) {
    return `问 ${opening.name}…`;
  }
  // The composer is the one surface a user types into, so a wait that ends
  // on its own says so rather than reading as a dead end.
  if (opening?.harness?.initializing) {
    return `正在启动 ${harnessDisplayName(opening)}…`;
  }
  return "还没有能回答的";
}

// Strings the landing paints. Facts come from the opening. This file owns
// the sentences so Chat and the tests cannot drift.
export function landingCopy(opening) {
  const name = harnessDisplayName(opening);
  const harness = opening?.harness;
  const missing = harness?.missing;

  // Buttons are the first tier and the command the second. With no button,
  // the command is the only path, so it drops the "Or".
  if (opening?.configured && opening.enabled && opening.login) {
    const signIn = loginPresentation(opening).actions;
    const buttons = signIn.length > 0;
    const terminal = !BUTTONS_ONLY.has(opening.harness_name);
    return {
      title: `${name} 需要登录`,
      lede: terminal
        ? `${name} 正在运行但尚未登录。登录后点击重试，或在下方选择其他 Harness。`
        : `${name} 正在运行但尚未登录。请登录，或在下方选择其他 Harness。`,
      // Retry re-asks the Harness already picked. The buttons stay for a
      // different one.
      retry: true,
      command: terminal ? opening.login : null,
      signInLabel: buttons ? "登录方式：" : null,
      hint: buttons ? "或在终端运行：" : "在终端运行：",
      // The Harness opens the browser itself and may prefill a code that never
      // reaches us. The click is what the user vouches for.
      signInWaiting: buttons
        ? `在浏览器里完成登录。该页面上的任何代码都来自 ${name}，只有你刚点击了这个按钮时才继续。`
        : null,
      signIn,
    };
  }

  if (!opening?.configured) {
    return {
      title: "连接一个 Harness 开始使用",
      lede: "选择一个智能体运行时来驱动这个聊天。每个运行时各自登录——这里不保存凭据。",
      command: null,
      signInLabel: null,
      hint: null,
      signIn: [],
    };
  }

  if (!opening.enabled) {
    return {
      title: "聊天已关闭",
      lede: "在设置里重新打开 AI，或在下方连接一个 Harness。",
      command: null,
      signInLabel: null,
      hint: null,
      signIn: [],
    };
  }

  if (missing) {
    const installHint = harness.install ? ` 可从 ${harness.install} 安装。` : "";
    return {
      title: `${name} 需要 \`${missing}\``,
      lede: `\`${missing}\` 尚未安装。Fidget 不自带 \`${missing}\`。${installHint} 然后再次点击 ${name}，或在下方选择其他 Harness。`,
      command: null,
      signInLabel: null,
      hint: null,
      signIn: [],
    };
  }

  if (harness?.initializing) {
    return {
      title: `正在初始化 ${name}…`,
      lede: `${name} 正在启动。首次运行可能需要下载，可能要等一会儿。Harness 响应后聊天即可使用。`,
      command: null,
      signInLabel: null,
      hint: null,
      signIn: [],
    };
  }

  // The launcher died, or preflight refused it. Only the reason is prose.
  // The command, the output, and the Node check stay raw text for the boxes.
  // A custom line's name is its whole path, which the Command box already shows.
  const failed = harness?.failed ?? harness?.unhealthy;
  if (failed) {
    const preset = Object.hasOwn(DISPLAY_NAMES, opening.harness_name ?? "");
    const { command, reason, output, node_check: nodeCheck } = failed;
    const why = String(reason ?? "").replace(/\.$/, "");
    let lede;
    if (!command) {
      lede = `${why}.`;
    } else if (output) {
      lede = `它 ${why}。以下是它的输出：`;
    } else {
      lede = `它 ${why}，且没有任何输出。`;
    }
    return {
      kicker: "Harness 出错",
      title: `${preset ? name : "Harness"} 启动失败`,
      lede,
      failure: { command: command || null, output: output || null, nodeCheck: nodeCheck || null },
      next: "修复上面的错误后重新选择它，或在下方选择其他 Harness。",
      command: null,
      signInLabel: null,
      hint: null,
      signIn: [],
    };
  }

  if (harness && !harness.alive) {
    return {
      title: `${name} 未运行`,
      lede: `${name} 已设置但还没启动。在此之前由静态权重回答。在下方选择其他 Harness。`,
      command: null,
      signInLabel: null,
      hint: null,
      signIn: [],
    };
  }

  return {
    title: "聊天已关闭",
    lede: "在设置里重新打开 AI，或在下方连接一个 Harness。",
    command: null,
    signInLabel: null,
    hint: null,
    signIn: [],
  };
}

// A bare URL, and the punctuation that ends the sentence around it rather
// than the URL. `http` too. The scheme check lives in Rust.
const URL_IN_TEXT = /https?:\/\/[^\s<>"'`]+/g;
const URL_TAIL = /[.,;:!?)\]]+$/;

// A landing sentence as text, code, and link segments. Backticks mark a
// command, a bare URL a link. Not Markdown, which would eat the backslashes
// and underscores of a path the Shell names in a failure.
export function inlineSegments(text) {
  const segments = [];
  const push = (kind, piece) => {
    const last = segments.at(-1);
    if (kind === "text" && last?.kind === "text") {
      last.text += piece;
    } else if (piece !== "") {
      segments.push({ kind, text: piece });
    }
  };
  const parts = String(text ?? "").split("`");
  // An odd number of backticks leaves the last one without a partner.
  const closed = parts.length % 2 === 1 ? parts.length : parts.length - 1;
  parts.forEach((part, i) => {
    if (i % 2 === 1 && i < closed) {
      push("code", part);
      return;
    }
    const plain = i % 2 === 1 ? `\`${part}` : part;
    let from = 0;
    for (const found of plain.matchAll(URL_IN_TEXT)) {
      const url = found[0].replace(URL_TAIL, "");
      push("text", plain.slice(from, found.index));
      push("link", url);
      from = found.index + url.length;
    }
    push("text", plain.slice(from));
  });
  return segments;
}

// Draw `text` through `textContent` only. The failure sentence is untrusted.
// A link is `.md-link`, so the log's click listener hands it to `open_link`.
export function drawInline(parent, text, doc = globalThis.document) {
  parent.replaceChildren(
    ...inlineSegments(text).map(({ kind, text: piece }) => {
      if (kind === "text") {
        return doc.createTextNode(piece);
      }
      const node = doc.createElement(kind === "code" ? "code" : "span");
      node.textContent = piece;
      if (kind === "link") {
        node.className = "md-link";
        node.dataset.href = piece;
        node.title = piece;
      }
      return node;
    }),
  );
}
