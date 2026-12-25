// The status bar's arithmetic: what each cell says for one push, and the
// countdown the window runs between pushes. Plus the header's one line about
// which mind answers, which the same module writes.

import assert from "node:assert/strict";
import { test } from "node:test";

import { mindLine, plainStatus, statusCells, untilWake } from "../src/chat-status.js";

// One push, as the Shell serializes it.
const push = {
  behavior: "prowl",
  primitive: "Walk",
  animation: "walk",
  state: "Grounded",
  happened: "poked",
  facing: 1,
  thinking: false,
};

test("the animation cell names the art drawn, then in parentheses the one asked for", () => {
  const cells = statusCells({ ...push, animation: "walk", asked_animation: "climb" }, 12_000);
  assert.equal(cells.animation, "walk (climb)");
});

test("the plain line says what was asked, not which strip drew it", () => {
  const plain = plainStatus(
    { ...push, behavior: null, animation: "walk", asked_animation: "climb", happened: null },
    null,
  );
  assert.equal(plain, "Climb");
});

test("a push fills every cell", () => {
  const cells = statusCells(push, 12_000);

  assert.equal(cells.behavior, "prowl");
  assert.equal(cells.primitive, "Walk");
  assert.equal(cells.animation, "walk");
  assert.equal(cells.state, "Grounded");
  assert.equal(cells.happened, "poked");
  assert.equal(cells.facing, "→");
  assert.equal(cells.director, "12秒后唤醒");
});

test("the Engine's own moments draw a dash, not a blank", () => {
  const cells = statusCells({ ...push, behavior: null, primitive: null }, 1000);

  assert.equal(cells.behavior, "—");
  assert.equal(cells.primitive, "—");
});

test("facing left mirrors the arrow", () => {
  assert.equal(statusCells({ ...push, facing: -1 }, 1000).facing, "←");
});

test("a turn on the wire displaces the countdown it would reset anyway", () => {
  assert.equal(statusCells({ ...push, thinking: true }, 5000).director, "思考中");
});

test("no wake coming reads as a dash rather than a number", () => {
  assert.equal(statusCells(push, null).director, "唤醒 —");
});

test("before the first push every cell says so", () => {
  const cells = statusCells(null, null);

  assert.equal(cells.behavior, "—");
  assert.equal(cells.state, "—");
  assert.equal(cells.director, "唤醒 —");
  assert.equal(cells.facing, "");
});

test("the countdown rounds up, and stops at due", () => {
  assert.equal(untilWake(11_400), "12秒");
  assert.equal(untilWake(1), "1秒");
  assert.equal(untilWake(0), "已到");
  // The window keeps counting between pushes, so a deadline goes negative.
  assert.equal(untilWake(-3000), "已到");
});

test("the countdown changes unit rather than growing", () => {
  assert.equal(untilWake(59_000), "59秒");
  assert.equal(untilWake(60_000), "1分");
  assert.equal(untilWake(119_000), "2分");
  // `Pace::CAP`, the longest wait the ambient arm ever counts down to.
  assert.equal(untilWake(7_200_000), "2小时");
});

// The header's line about which mind answers. Branch for branch with
// `settings::view::harness_state`, so Settings and Chat cannot disagree about it.
const http = { enabled: true, model: "gpt-4o-mini", host: "localhost:8000", harness: null };

test("with no Harness the header names the model and the host", () => {
  assert.equal(mindLine(http), "gpt-4o-mini · localhost:8000");
});

test("an attached Harness is named with the session that proves it is live", () => {
  const opening = {
    ...http,
    harness: {
      name: "hermes",
      session: "8cecc6dc-497f-4899-a827-a4e42fbdc1f2",
      alive: true,
      login: null,
    },
  };

  // The head of the id: a whole UUID leaves the header no room for the name
  // this window belongs to, and the session is here as proof rather than as a
  // value anyone reads back.
  assert.equal(mindLine(opening), "hermes · 会话 8cecc6dc");
});

// Set and not answering must not read like an attachment that came up.
test("a Harness that never came up says so rather than claiming the turn", () => {
  const opening = {
    ...http,
    harness: { name: "hermes", session: null, alive: false, login: null },
  };

  assert.equal(mindLine(opening), "hermes · 未运行");
});

test("a launcher that died at startup says it failed, not only that it is down", () => {
  const opening = {
    ...http,
    harness: { name: "codex", session: null, alive: false, login: null, failed: { command: "npx", reason: "exited before initialize", output: "", node_check: null } },
  };

  assert.equal(mindLine(opening), "codex · 启动失败");
});

// Apply starts the attach, so the handshake second is a wait and not a
// verdict. `not running` during that wait reads as broken.
test("a Harness still shaking hands says it is starting, not that it is down", () => {
  const opening = {
    ...http,
    harness: {
      name: "hermes",
      session: null,
      alive: false,
      login: null,
      initializing: true,
    },
  };

  assert.equal(mindLine(opening), "hermes · 正在启动");
});

// A missing launcher is not a child that died. Settings already names the
// binary (`harness_state`). `not running` there reads as a dead child.
test("a missing launcher names the binary rather than a dead child", () => {
  for (const name of ["claude", "codex", "pi"]) {
    const opening = {
      ...http,
      harness: {
        name,
        session: null,
        alive: false,
        login: null,
        missing: "npx",
      },
    };
    assert.equal(
      mindLine(opening),
      `${name} · \`npx\` 尚未安装`,
      `${name} is an npx adapter, so the header has to name npx`,
    );
  }
});

test("a missing first-party CLI names that binary, not npx", () => {
  const opening = {
    ...http,
    harness: {
      name: "cursor-agent",
      session: null,
      alive: false,
      login: null,
      missing: "cursor-agent",
    },
  };
  assert.equal(
    mindLine(opening),
    "cursor-agent · `cursor-agent` 尚未安装",
  );
});

test("not signed in outranks the session, and names the login command", () => {
  const opening = {
    ...http,
    harness: { name: "hermes", session: "655092d4", alive: true, login: "hermes login" },
  };

  assert.equal(mindLine(opening), "hermes · 未登录 — `hermes login`");
});

test("attached before a session opens claims no session", () => {
  const opening = {
    ...http,
    harness: { name: "hermes", session: null, alive: true, login: null },
  };

  assert.equal(mindLine(opening), "hermes · 还没有会话");
});

test("switched off there is no mind to name", () => {
  assert.equal(mindLine({ ...http, enabled: false }), "静态权重");
  assert.equal(
    mindLine({
      ...http,
      enabled: false,
      harness: { name: "hermes", session: "655092d4", alive: true, login: null },
    }),
    "静态权重",
  );
});

test("the header says nothing before the first opening arrives", () => {
  assert.equal(mindLine(null), "");
});

// The Shell sends empty strings only when it could not read its own inspect.
test("an endpoint the Shell could not read draws nothing, not a separator", () => {
  assert.equal(mindLine({ ...http, model: "", host: "" }), "");
});

test("plain status says Thinking when a turn is on the wire", () => {
  assert.equal(plainStatus({ ...push, thinking: true }, 12_000), "思考中…");
});

test("plain status reflects behavior as human-readable activity", () => {
  assert.equal(
    plainStatus({ ...push, behavior: "prowl", happened: null }, 24_000),
    "Prowl (walk) · 24秒后有下一个想法",
  );
  assert.equal(plainStatus({ ...push, behavior: "nap", happened: null }, 60_000), "Nap (walk) · 1分后有下一个想法");
  assert.equal(plainStatus({ ...push, behavior: "supervise", happened: null }, 0), "Supervise (walk)");
});

// Collapsed, the Behavior is the sentence and the Animation it plays sits in
// parentheses, so the two names never read as one. Same name, said once.
test("plain status names the animation beside the behavior", () => {
  const quiet = { ...push, happened: null };
  assert.equal(plainStatus({ ...quiet, behavior: "greet", animation: "wave" }, null), "Greet (wave)");
  assert.equal(plainStatus({ ...quiet, behavior: "prowl", animation: "idle_breathe" }, null), "Prowl (idle breathe)");
  assert.equal(
    plainStatus({ ...quiet, behavior: "prowl", animation: "walk", asked_animation: "climb" }, null),
    "Prowl (climb)",
  );
  assert.equal(plainStatus({ ...quiet, behavior: "walk", animation: "walk" }, null), "Walk");
  assert.equal(plainStatus({ ...quiet, behavior: "sit", animation: null }, null), "Sit");
});

test("plain status falls back to animation when behavior is null", () => {
  assert.equal(
    plainStatus({ ...push, behavior: null, animation: "walk", happened: null }, 30_000),
    "Walk · 30秒后有下一个想法",
  );
  assert.equal(
    plainStatus({ ...push, behavior: null, animation: "fall", happened: null }, 5000),
    "Fall · 5秒后有下一个想法",
  );
  assert.equal(plainStatus({ ...push, behavior: null, animation: "sit", happened: null }, null), "Sit");
});

test("plain status falls back to primitive when behavior and animation are null", () => {
  assert.equal(
    plainStatus({ ...push, behavior: null, animation: null, primitive: "Sleep", happened: null }, 120_000),
    "Sleep · 2分后有下一个想法",
  );
  assert.equal(
    plainStatus({ ...push, behavior: null, animation: null, primitive: "Walk", happened: null }, 0),
    "Walk",
  );
});

test("plain status appends happened cue when present", () => {
  assert.equal(plainStatus({ ...push, behavior: "sit", happened: "poked" }, 30_000), "Sit (walk) · 刚被戳了一下");
  assert.equal(
    plainStatus({ ...push, behavior: "prowl", happened: "spoken to" }, 60_000),
    "Prowl (walk) · 刚被搭话",
  );
  assert.equal(plainStatus({ ...push, behavior: "greet", happened: "summoned" }, null), "Greet (walk) · 刚被召唤");
});

test("plain status omits wake countdown when happened cue is present", () => {
  assert.equal(plainStatus({ ...push, behavior: "walk", happened: "thrown" }, 24_000), "Walk · 刚被扔出去");
  assert.equal(plainStatus({ ...push, behavior: "inspect", happened: "poked" }, 90_000), "Inspect (walk) · 刚被戳了一下");
});

test("plain status humanizes unknown behaviors by cleaning the name", () => {
  assert.equal(
    plainStatus({ ...push, behavior: "custom_behavior", happened: null }, 30_000),
    "Custom behavior (walk) · 30秒后有下一个想法",
  );
  assert.equal(plainStatus({ ...push, behavior: "test-name", happened: null }, 0), "Test name (walk)");
});

test("plain status cleans behavior names generically", () => {
  assert.equal(
    plainStatus({ ...push, behavior: "fidget", happened: null }, 15_000),
    "Fidget (walk) · 15秒后有下一个想法",
  );
  assert.equal(
    plainStatus({ ...push, behavior: "meditate", happened: null }, 120_000),
    "Meditate (walk) · 2分后有下一个想法",
  );
  assert.equal(
    plainStatus({ ...push, behavior: "power_down", happened: null }, 60_000),
    "Power down (walk) · 1分后有下一个想法",
  );
});

test("plain status says Idle when behavior/animation/primitive are all null", () => {
  assert.equal(
    plainStatus({ ...push, behavior: null, animation: null, primitive: null, happened: null }, 24_000),
    "空闲 · 24秒后有下一个想法",
  );
  assert.equal(
    plainStatus({ ...push, behavior: null, animation: null, primitive: null, happened: null }, 0),
    "空闲",
  );
  assert.equal(
    plainStatus({ ...push, behavior: null, animation: null, primitive: "—", happened: null }, 30_000),
    "空闲 · 30秒后有下一个想法",
  );
});

test("plain status says Starting up before the first push", () => {
  assert.equal(plainStatus(null, null), "正在启动…");
});

// The Shell's stable keys and the exact, case-sensitive label for each,
// written out here rather than imported so a changed label fails.
test("the source cell spells each Animation source with its approved label", () => {
  const labels = {
    idle_loop: "空闲循环",
    engine: "引擎",
    local_director: "本地导演",
    ai_requested: "AI 请求",
    ai_mcp: "AI MCP",
    user_invoked: "用户触发",
    ai_feedback: "AI 反馈",
    onboarding: "新手引导",
  };
  for (const [source, label] of Object.entries(labels)) {
    assert.equal(statusCells({ ...push, source }, 1000).source, label, source);
  }
});

test("before the first push the source is a dash, not a guessed Idle Loop", () => {
  assert.equal(statusCells(null, null).source, "—");
  assert.equal(statusCells({ ...push, source: "elsewhere" }, 1000).source, "—");
});

test("the source is not part of the collapsed plain line", () => {
  const plain = plainStatus({ ...push, source: "ai_mcp" }, 1000);
  assert.equal(plain, plainStatus(push, 1000));
  assert.ok(!plain.includes("AI MCP"), plain);
});
