
// What the status bar draws from one push and the clock, and which mind
// answers. Split from chat.js, which reads `window.__TAURI__` at import,
// so node can load this.

// What a cell says when there is nothing to say. A blank cell reads as a
// bar that broke.
const NONE = "—";

// Milliseconds until the next proactive wake, in the largest unit that still
// counts. Rounded up, and `due` past zero. Three characters fit the bar.
export function untilWake(ms) {
  if (ms === null || ms === undefined) {
    return NONE;
  }
  const secs = Math.ceil(ms / 1000);
  if (secs <= 0) {
    return "已到";
  }
  if (secs < 60) {
    return `${secs}秒`;
  }
  const mins = Math.ceil(secs / 60);
  return mins < 60 ? `${mins}分` : `${Math.ceil(mins / 60)}小时`;
}

// Writes `wake in 4m`, so a reader new to the bar sees a countdown. `wake due`
// and `wake —` need no `in`.
function wakeLabel(countdown) {
  return countdown === "已到" ? "该唤醒了" : countdown === NONE ? `唤醒 ${countdown}` : `${countdown}后唤醒`;
}

// The Shell's key for who owns the art on screen, as the label the bar
// shows. Exact and case-sensitive, since the labels are the vocabulary.
const SOURCE_LABELS = {
  idle_loop: "空闲循环",
  engine: "引擎",
  local_director: "本地导演",
  ai_requested: "AI 请求",
  ai_mcp: "AI MCP",
  user_invoked: "用户触发",
  ai_feedback: "AI 反馈",
  onboarding: "新手引导",
};

// One push, plus how much of its countdown is left, as each cell's text.
// `status` is null until the first arrives, and every cell says so.
export function statusCells(status, msLeft) {
  return {
    behavior: status?.behavior ?? NONE,
    primitive: status?.primitive ?? NONE,
    animation: animationCell(status),
    state: status?.state ?? NONE,
    // Nothing rather than an arrow before the first push. A guessed arrow is a lie.
    facing: status ? (status.facing < 0 ? "←" : "→") : "",
    // One fact, not both. This cell held the widest pair, and a wake resets
    // the countdown, so under a turn on the wire it is always the full wait.
    director: status?.thinking ? "思考中" : wakeLabel(untilWake(status ? msLeft : null)),
    happened: status?.happened ?? NONE,
    // A dash until a push names a source this window knows. Never a guess.
    source: SOURCE_LABELS[status?.source] ?? NONE,
  };
}

// The art on screen, then the name the Engine asked with when a variant, a
// fallback or a Left Strip drew something else: `walk (climb)`.
function animationCell(status) {
  const drawn = status?.animation;
  if (!drawn) return NONE;
  const asked = status.asked_animation;
  return asked && asked !== drawn ? `${drawn} (${asked})` : drawn;
}

// What the fidget is doing right now, without Primitive or State vocabulary.
export function plainStatus(status, msLeft) {
  if (!status) {
    return "正在启动…";
  }
  if (status.thinking) {
    return "思考中…";
  }

  let parts = [];
  const activity = humanizeActivity(status);
  if (activity) {
    parts.push(activity);
  } else {
    parts.push("空闲");
  }

  const cue = humanizeHappened(status.happened);
  if (cue) {
    parts.push(cue);
  }

  const wake = untilWake(msLeft);
  if (wake !== "已到" && wake !== NONE && !cue) {
    parts.push(`${wake}后有下一个想法`);
  }

  return parts.join(" · ");
}

function humanizeActivity(status) {
  // The name asked for, not the strip drawn: the plain line says what the
  // Character is doing, and a variant or a Left Strip is how it looks doing it.
  const asked = status.asked_animation ?? status.animation;
  if (status.behavior) {
    const readable = humanizeBehavior(status.behavior);
    if (readable) {
      // In parentheses, so the Animation never reads as a second Behavior.
      const art =
        asked && asked !== NONE ? (nameLabel(asked) ?? asked.replace(/[_-]/g, " ")) : null;
      return art && art.toLowerCase() !== readable.toLowerCase() ? `${readable} (${art})` : readable;
    }
  }

  if (asked) {
    const readable = humanizeAnimation(asked);
    if (readable) {
      return readable;
    }
  }

  if (status.primitive && status.primitive !== NONE) {
    const readable = humanizePrimitive(status.primitive);
    if (readable) {
      return readable;
    }
  }

  return null;
}

function humanizeBehavior(behavior) {
  if (!behavior || behavior === NONE) {
    return null;
  }

  return nameLabel(behavior) ?? cleanName(behavior);
}

function humanizeAnimation(animation) {
  if (!animation || animation === NONE) {
    return null;
  }

  return nameLabel(animation) ?? cleanName(animation);
}

function humanizePrimitive(primitive) {
  if (!primitive || primitive === NONE) {
    return null;
  }

  return nameLabel(primitive) ?? cleanName(primitive);
}

function humanizeHappened(happened) {
  if (!happened || happened === NONE) {
    return null;
  }

  const map = {
    poked: "刚被戳了一下",
    summoned: "刚被召唤",
    thrown: "刚被扔出去",
    grabbed: "刚被拎起来",
    dropped: "刚被放下",
    "spoken to": "刚被搭话",
  };

  return map[happened] || `刚${happened}`;
}

// Engine and shipped-pack names the plain line would otherwise show in
// English (`Idle · 刚被戳了一下`). Character-authored names not listed
// here (the Zsiga pack's are already Chinese) pass through untouched.
const NAME_LABELS = {
  idle: "空闲",
  idle_breathe: "空闲",
  walk: "走路",
  sit: "坐下",
  sleep: "睡觉",
  nap: "打盹",
  talk: "说话",
  listen: "听着",
  climb: "爬边",
  fall: "掉落",
  land: "落地",
  react: "反应",
  hold: "抓边",
  grab: "被拎起",
  jump: "跳跃",
  wave: "挥手",
  greet: "打招呼",
  stroll: "散步",
  prowl: "巡逻",
  ponder: "思考",
  supervise: "盯着",
  inspect: "查看",
  meditate: "冥想",
  power_down: "关机",
  fidget: "摆弄",
  perch: "挂边",
  drag: "被拖着",
  throw: "被扔",
  summon: "被召唤",
  poke: "被戳",
  chat: "陪聊",
  think: "思考",
  waiting: "等待",
  failed: "失败",
};

function nameLabel(raw) {
  if (!raw) return null;
  return NAME_LABELS[raw.toLowerCase()] ?? null;
}

function cleanName(raw) {
  if (!raw) {
    return null;
  }
  const cleaned = raw.replace(/_/g, " ").replace(/-/g, " ");
  return cleaned.charAt(0).toUpperCase() + cleaned.slice(1);
}

// Which mind answers, beside who you are talking to. A statement, never a
// control. An install the user can still make is `missing`, not `not running`.
export function mindLine(opening) {
  if (!opening) {
    return "";
  }
  if (!opening.enabled) {
    return "静态权重";
  }
  const harness = opening.harness;
  if (!harness) {
    // Nothing rather than a bare separator. Empty strings mean the Shell could
    // not read its own inspect, and the dot is punctuation pretending to be a fact.
    return opening.model && opening.host ? `${opening.model} · ${opening.host}` : "";
  }
  if (harness.login) {
    return `${harness.name} · 未登录 — \`${harness.login}\``;
  }
  if (harness.missing) {
    return `${harness.name} · \`${harness.missing}\` 尚未安装`;
  }
  if (harness.unhealthy) {
    return `${harness.name} · 状态异常`;
  }
  // Before `not running`. Over the handshake that names a state the user
  // would have to act on, when the only thing to do is wait.
  if (harness.initializing) {
    return `${harness.name} · 正在启动`;
  }
  if (harness.failed) {
    return `${harness.name} · 启动失败`;
  }
  if (!harness.alive) {
    return `${harness.name} · 未运行`;
  }
  if (!harness.session) {
    return `${harness.name} · 还没有会话`;
  }
  // The head of the id. A full UUID pushes the Instance name off a 420-point
  // header, and Settings draws the id in full, so the head cannot disagree.
  return `${harness.name} · 会话 ${harness.session.slice(0, 8)}`;
}
