// The Chat surface is one window per Summoned Character Instance, drawn by
// fidget rather than by whatever answers. Like the overlay it holds no
// authoritative state. The Shell owns the session behind it.
import { elicitChoices, elicitSays, inputMarkdown } from "./chat-ask.js";
import { drawAskDetails } from "./chat-ask-row.js";
import { mountChatAppearance } from "./chat-appearance.js";
import {
  canAnswer,
  composerPlaceholder,
  drawInline,
  harnessDisplayName,
  landingCopy,
} from "./chat-connect.js";
import { createNamesNotice } from "./chat-names-hint.js";
import { planSteps } from "./chat-plan.js";
import { applyChatUiClass, applyPlatform } from "./chat-ui-class.js";
import { MISSING_ANSWER, createChatTurns } from "./chat-settle.js";
import { createComposerRecall } from "./chat-recall.js";
import { createThinking } from "./chat-thinking.js";
import { stampWhen } from "./chat-stamp.js";
import { cupModel } from "./caffeinate-cup.js";
import { mindLine, plainStatus, statusCells } from "./chat-status.js";
import { STALL_MS, idlePhase, phaseLine, reducePhase } from "./turn-phase.js";
import { appendReply, drawReply, drawThought, replaceReply, stripUnsafe } from "./markdown.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const chat = window.__TAURI__.webviewWindow.getCurrentWebviewWindow();

// The label is `chat-` and the Instance's id, which is how the Shell addresses
// this window. Read from the label because a webview cannot be handed arguments
// at creation, and an event emitted then would reach no listener.
const instance = chat.label.replace(/^chat-/, "");

const log = document.getElementById("log");
const caffeinate = document.getElementById("caffeinate");
const caffeinateLabel = document.getElementById("caffeinate-label");
const recall = createComposerRecall(log);
// New lines stay under the landing until this Harness can answer.
let holdLogAtTop = false;
const plan = document.getElementById("plan");
const namesHintEl = document.getElementById("names-hint");
const empty = document.getElementById("empty");
const composer = document.getElementById("composer");
const line = document.getElementById("line");
const send = document.getElementById("send");

const promptTab = document.getElementById("prompt");
const promptText = document.getElementById("prompt-text");
const promptSaid = document.getElementById("prompt-said");
const promptSave = document.getElementById("prompt-save");
const promptDiscard = document.getElementById("prompt-discard");
const promptConfirm = document.getElementById("prompt-confirm");
const promptCancel = document.getElementById("prompt-cancel");

const cells = Object.fromEntries(
  ["behavior", "primitive", "animation", "state", "facing", "director", "happened", "source"].map(
    (name) => [name, document.getElementById(`s-${name}`)],
  ),
);

const plainEl = document.getElementById("s-plain");

// The WHO label on the Instance's own turns, filled in once the Shell says who
// this window belongs to.
let them = "";

// Last stamped instant in this window, so a line after midnight can say the
// new day once.
let previousAt = null;

// The last thing the Shell said about the Spatial Layer, and when the proactive
// wake it named falls due. The Shell pushes that deadline once rather than a
// number every second; the arithmetic between costs the frame loop nothing.
let status = null;
let wakeAt = null;

function paint() {
  const left = wakeAt === null ? null : Math.max(0, wakeAt - performance.now());
  const drawn = statusCells(status, left);
  for (const [name, node] of Object.entries(cells)) {
    node.textContent = drawn[name];
    // A narrow Chat ellipsizes a long value; hovering reads it whole.
    node.title = drawn[name];
  }
  plainEl.textContent = plainStatus(status, left);
}

// Turns waiting on an answer, oldest first. The Shell answers them in the
// order it took them and refuses a line typed while one is still waiting, so
// the oldest row takes the next answer and the newest takes a refusal.
const turns = createChatTurns();

const names = createNamesNotice({
  act: (action) => invoke("names_hint_act", { action }),
});

function paintNames(painted) {
  if (!painted.changed || !namesHintEl) return;
  const view = painted.view;
  namesHintEl.replaceChildren();
  if (view.visible) {
    const heading = document.createElement("h2");
    heading.textContent = view.heading;
    const body = document.createElement("p");
    body.textContent = view.body;
    const actions = document.createElement("div");
    actions.className = "names-hint-actions";
    for (const button of view.buttons) {
      const node = document.createElement("button");
      node.type = "button";
      node.textContent = button.label;
      node.addEventListener("click", () => {
        names
          .press(button.action)
          .then(paintNames)
          .catch((why) => {
            console.error("chat: the notice did not reach the shell:", why);
          });
      });
      actions.append(node);
    }
    namesHintEl.append(heading, body, actions);
  }
  namesHintEl.hidden = !view.visible;
}

function el(cls, tag) {
  const node = document.createElement(tag || "div");
  node.className = cls;
  return node;
}

function add(node) {
  log.append(node);
  log.scrollTop = holdLogAtTop ? 0 : log.scrollHeight;
  return node;
}

function when(at) {
  const instant = typeof at === "number" ? new Date(at) : new Date();
  const stamp = stampWhen(instant, previousAt);
  previousAt = instant;
  const node = el("when", "time");
  node.dateTime = stamp.datetime;
  node.title = stamp.title;
  node.textContent = stamp.label;
  return node;
}

function said(who, text, cls, at) {
  const row = el(`row ${cls}`);
  const cluster = el("who");
  const label = el("who-label");
  label.textContent = who;
  cluster.append(label, when(at));
  // Only what answered gets its Markdown drawn. The user's own turn
  // stays the characters they typed: they wrote punctuation, not a document.
  const body = el(cls === "them" ? "said md" : "said");
  if (cls === "them") {
    drawReply(body, text);
  } else {
    body.textContent = text;
  }
  row.append(cluster, body);
  return add(row);
}

// A turn's answer, opened empty with a blinking caret. Dialogue updates grow
// the row via replaceReply, and the caret stays until the final reply lands.
function opening_answer() {
  const row = said(them, "", "them");
  const caret = el("caret", "span");
  caret.textContent = "▍";
  row.querySelector(".said").append(caret);
  return row;
}

function arrived(row, text) {
  const body = row.querySelector(".said");
  replaceReply(body, text);
  log.scrollTop = log.scrollHeight;
}

function settled(row) {
  row.querySelector(".caret")?.remove();
  endPhase(row);
}

// The muted line beside an answer that has not landed. The clock is the
// window's. Tests drive the same rules with their own `now`.
let phase = idlePhase();
let phaseRow = null;
let phaseTimer = null;

function paintPhase(now) {
  clearTimeout(phaseTimer);
  phaseTimer = null;
  if (!phaseRow) {
    return;
  }
  const text = phaseLine(phase, now);
  let node = phaseRow.querySelector(".phase");
  if (!text) {
    node?.remove();
    return;
  }
  if (!node) {
    node = el("phase", "p");
    phaseRow.append(node);
  }
  node.textContent = text;
  const wait = STALL_MS - (now - phase.lastAt);
  if (wait > 0) {
    phaseTimer = setTimeout(() => paintPhase(Date.now()), wait);
  }
}

function armPhase(row, fresh) {
  phase = reducePhase(phase, { type: "open", at: Date.now(), fresh: Boolean(fresh) });
  phaseRow = row;
  paintPhase(Date.now());
}

function disarmPhase() {
  phase = reducePhase(phase, { type: "close" });
  clearTimeout(phaseTimer);
  phaseTimer = null;
  phaseRow?.querySelector(".phase")?.remove();
  phaseRow = null;
}

function endPhase(row) {
  if (row === phaseRow) {
    disarmPhase();
  }
}

function hearPhase(event) {
  phase = reducePhase(phase, event);
  paintPhase(event.at);
}

// The Harness's thinking, one row per turn in the log. The Shell
// sends the whole thought so far, so a row is redrawn rather than appended to.
const thinkingRows = new Map();
// One row per call. An update replaces only the fields it carries, as ACP
// does, so a later status does not wipe what the call already showed.
const toolRows = new Map();

// A row whose title opens and closes the text under it: Thinking, and the
// prompts and tool calls a loaded session replays. `stamp` is a `when` node,
// or nothing for a row the replay gave no time.
function foldRow(cls, title, stamp) {
  const row = el(`row thinking ${cls}`);
  const toggle = el("who thinking-toggle", "button");
  toggle.type = "button";
  const label = el("who-label");
  label.textContent = title;
  toggle.append(label);
  if (stamp) toggle.append(stamp);
  row.append(toggle, el("said"));
  return row;
}

function fold(row, open) {
  row.querySelector(".said").hidden = !open;
  row.querySelector(".thinking-toggle").setAttribute("aria-expanded", String(open));
}

function drawThinking(view) {
  let row = thinkingRows.get(view.id);
  if (!row) {
    row = foldRow("", "思考中", when(view.at));
    row.querySelector(".thinking-toggle").addEventListener("click", () => thinking.toggle(view.id));
    thinkingRows.set(view.id, row);
    add(row);
    // Under the question it belongs to, above the answer still on its way.
    lowerCaret();
  }
  drawThought(row.querySelector(".said"), view.text);
  fold(row, view.state !== "collapsed");
  row.dataset.state = view.state;
  if (view.state === "streaming") log.scrollTop = log.scrollHeight;
}

const thinking = createThinking(drawThinking);

// The agent's steps, replaced whole on every update because that is how ACP
// sends them. The current step is scrolled to, or a plan longer than
// the cap would leave the reader looking at step one.
function stepRows(steps) {
  return steps.map((step) => {
    const row = el("step");
    row.dataset.status = step.status;
    row.dataset.priority = step.priority;
    row.textContent = step.text;
    return row;
  });
}

function showPlan(steps) {
  plan.replaceChildren(...stepRows(steps));
  plan.hidden = !steps.length;
  plan.querySelector('[data-status="in_progress"]')?.scrollIntoView({ block: "nearest" });
}

function note(text) {
  const row = el("note");
  row.append(when(), document.createTextNode(text));
  return add(row);
}

// The pieces of the launcher's Harness error landing, in the log: a
// turn failure arrives mid-conversation, so it cannot take the whole surface.
// The box takes textContent: what a Harness answered is never markup.
function harnessError(said) {
  const row = el("note harness-error");
  const kicker = el("kicker", "p");
  kicker.textContent = "Harness 出错";
  const title = el("", "h2");
  title.textContent = `${harnessDisplayName(lastOpening)} 没能回答`;
  const lede = el("", "p");
  lede.textContent = "它返回了错误，而不是回复：";
  const part = el("failure-part", "section");
  const label = el("", "h3");
  label.textContent = "错误输出";
  const box = el("failure-box error", "pre");
  box.textContent = said;
  part.append(label, box);
  row.append(when(), kicker, title, lede, part);
  return add(row);
}

// A link in a reply opens in the user's browser. One listener on the log, not
// one per link: every reply redraws its row as chunks arrive. `open_link`
// decides the accepted scheme in Rust; `data-href` is untrusted text.
log.addEventListener("click", (event) => {
  const link = event.target.closest?.(".md-link[data-href]");
  if (!link) {
    return;
  }
  const where = link.dataset.href;
  invoke("open_link", { url: where }).catch((why) => {
    console.error("chat: that link did not open:", why);
    note(`那个链接没能打开：${why}。`);
  });
});

// The rows still offering buttons, by request id, with the line each one's
// handle keeps once settled. One request reaches every open window and only
// one of them takes the click, so the Shell's settled event retires the rest.
const asks = new Map();

// An ask is a fold, open while it waits. Settling shuts it with what was asked
// and what won in the handle. Its buttons come in filled, or the log would
// scroll to a bottom without them.
function askRow(request, heading, body, buttons) {
  const row = el("row ask");
  const toggle = el("who thinking-toggle", "button");
  toggle.type = "button";
  const label = el("who-label");
  label.textContent = `${them} · 提问`;
  toggle.append(label);
  toggle.addEventListener("click", () => fold(row, toggle.getAttribute("aria-expanded") !== "true"));
  body.append(buttons);
  row.append(toggle, body);
  fold(row, true);
  asks.set(request, { row, heading });
  add(row);
  lowerCaret();
  return row;
}

// Disabled at once so a second click cannot be sent, but nothing is marked
// chosen until the Shell says what won: see `retire`. Focus moves to the
// handle, or it would fall out of the log with the button that held it.
function sendOnce(buttons) {
  const row = buttons.closest(".row.ask");
  if (row.contains(document.activeElement)) {
    row.querySelector(".thinking-toggle").focus();
  }
  for (const button of buttons.querySelectorAll("button")) {
    button.disabled = true;
  }
}

// The first line the Harness wrote, which is what a folded handle has room for.
function firstLine(text, fallback) {
  return text.split(/\r?\n/).map((line) => line.trim()).find(Boolean) ?? fallback;
}

// A request nothing can answer any more: its buttons go dead and the row folds.
// `option` is the winner on the Shell's word, since a local click may have lost;
// none means the turn ended or the link finished elsewhere.
function retire(request, option) {
  const held = asks.get(request);
  if (!held) {
    return;
  }
  asks.delete(request);
  const { row, heading } = held;
  let answer = option ? "已回答" : "已关闭";
  for (const button of row.querySelectorAll(".options button")) {
    button.disabled = true;
    button.setAttribute("aria-disabled", "true");
    if (option && button.dataset.option === option) {
      button.classList.add("chosen");
      answer = button.textContent;
    }
  }
  const what = el("ask-heading", "span");
  what.textContent = heading;
  what.title = heading;
  const won = el("ask-answer", "span");
  won.textContent = ` · ${answer}`;
  won.title = answer;
  row.querySelector(".thinking-toggle .who-label").replaceChildren(what, won);
  row.dataset.state = "settled";
  fold(row, false);
}

// A permission request, drawn as the options the Harness offered. A click is
// the only answer; a timed-out turn is cancelled by the Shell, not decided
// . A repeat arrives when a late-opening window is handed unsettled asks.
function asked(ask) {
  if (asks.has(ask.request)) {
    return null;
  }
  const body = el("said");
  drawAskDetails(body, ask);
  const buttons = el("options");
  for (const option of ask.options) {
    const button = el("", "button");
    button.type = "button";
    button.textContent = option.name || option.id;
    button.dataset.option = option.id;
    button.addEventListener("click", () => {
      sendOnce(buttons);
      invoke("permission_answer", { request: ask.request, option: option.id }).catch((why) => {
        console.error("chat: the answer did not reach the Harness:", why);
        note("那个回答没能送达。");
      });
    });
    buttons.append(button);
  }
  return askRow(
    ask.request,
    firstLine(body.querySelector(".ask-title")?.textContent ?? "", `${them} · 提问`),
    body,
    buttons,
  );
}

// The caret of the turn on the wire moves under an ask raised mid-turn, or
// the answer fills a row above the ask and reads as an answer that came
// before the question, with nothing after the user's Yes.
function lowerCaret() {
  const turn = turns.newest();
  if (turn?.them) {
    add(turn.them);
  }
}

// One `elicitation/create` form. Options are the schema's first enum, or for
// a URL form the link itself, drawn in full so the user can check it.
function elicited(form) {
  if (asks.has(form.request)) {
    return null;
  }
  const said = elicitSays(form);
  const body = el("said");
  body.textContent = said;
  if (form.url) {
    const link = el("ask-code", "code");
    link.textContent = form.url;
    body.append(link);
  }
  const buttons = el("options");
  for (const choice of elicitChoices(form)) {
    const button = el("", "button");
    button.type = "button";
    button.textContent = choice.name;
    button.dataset.option = choice.value ?? "decline";
    button.addEventListener("click", () => {
      sendOnce(buttons);
      const opened = choice.url ? invoke("open_link", { url: choice.url }) : Promise.resolve();
      opened
        .then(() => invoke("elicitation_answer", { request: form.request, value: choice.value }))
        .catch((why) => {
          console.error("chat: the answer did not reach the Harness:", why);
          note("那个回答没能送达。");
        });
    });
    buttons.append(button);
  }
  return askRow(form.request, firstLine(said, `${them} · 提问`), body, buttons);
}

const applyChatAppearance = mountChatAppearance(document.documentElement);

// Ready is `canAnswer`. Configured is not enough when the launcher is missing
// or the child never came up. The composer is disabled rather than hidden so
// it reads as waiting, and method buttons rebuild so a dropped one cannot linger.
const retry = document.getElementById("landing-retry");
let signingIn = false;

function setPickersDisabled(disabled) {
  for (const btn of document.querySelectorAll(".connect-btn")) {
    btn.disabled = disabled;
  }
}

function paintSignIn(actions, waiting) {
  const host = document.getElementById("landing-sign-in");
  host.replaceChildren();
  for (const action of actions) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "sign-in-btn";
    button.textContent = action.label;
    button.addEventListener("click", () => {
      if (signingIn) return;
      signingIn = true;
      const pending = document.createElement("p");
      pending.className = "hint sign-in-waiting";
      drawInline(pending, waiting);
      button.after(pending);
      button.disabled = true;
      // A Retry or a pick during the device flow would race this open for the session.
      retry.disabled = true;
      setPickersDisabled(true);
      invoke("sign_in", { instance, methodId: action.id })
        .catch((why) => note(String(why)))
        .finally(() => {
          signingIn = false;
          pending.remove();
          button.disabled = false;
          retry.disabled = false;
          setPickersDisabled(false);
        });
    });
    host.append(button);
  }
  host.hidden = actions.length === 0;
}

let lastOpening = null;

function attached(opening) {
  lastOpening = opening;
  const ready = canAnswer(opening);
  const isHttpMode = opening.configured && !opening.harness_name;

  empty.hidden = ready;
  line.disabled = !ready;
  send.disabled = !ready;
  line.placeholder = composerPlaceholder(opening);

  const html = document.documentElement;
  applyChatUiClass(html, opening.chat_ui || "minimal");
  applyChatAppearance(opening.chat_appearance);

  const landing = document.getElementById("landing");
  const httpEmpty = document.getElementById("empty-http");
  const httpOff = document.getElementById("empty-http-off");

  landing.hidden = true;
  httpEmpty.hidden = true;
  httpOff.hidden = true;

  paintSignIn([]);
  document.getElementById("landing-sign-in-label").hidden = true;

  if (ready) {
    holdLogAtTop = false;
    return true;
  }

  if (isHttpMode) {
    if (opening.enabled) {
      httpEmpty.hidden = false;
    } else {
      httpOff.hidden = false;
    }
  } else {
    landing.hidden = false;
    landing.dataset.initializing = opening.harness?.initializing ? "true" : "false";

    const title = document.getElementById("landing-title");
    const lede = document.getElementById("landing-lede");
    const command = document.getElementById("landing-command");
    const hint = document.getElementById("landing-hint");
    const copy = landingCopy(opening);
    paintSignIn(copy.signIn, copy.signInWaiting);
    retry.hidden = !copy.retry;

    drawInline(title, copy.title);
    drawInline(lede, copy.lede);
    paintFailure(landing, copy);
    const signInLabel = document.getElementById("landing-sign-in-label");
    signInLabel.textContent = copy.signInLabel ?? "";
    signInLabel.hidden = !copy.signInLabel;
    if (copy.command) {
      command.textContent = copy.command;
      command.hidden = false;
      drawInline(hint, copy.hint);
      hint.hidden = false;
    } else {
      command.hidden = true;
      hint.hidden = true;
    }
  }

  return ready;
}

// The failed landing's kicker, boxes and next step. Every other landing hides
// them. The boxes take textContent: what a launcher printed is never markup.
function paintFailure(landing, copy) {
  const failure = copy.failure ?? null;
  landing.classList.toggle("failed", failure !== null);
  const kicker = document.getElementById("landing-kicker");
  kicker.textContent = copy.kicker ?? "";
  kicker.hidden = !copy.kicker;
  document.getElementById("landing-failure").hidden = failure === null;
  for (const [part, text] of [
    ["output", failure?.output],
    ["command", failure?.command],
    ["check", failure?.nodeCheck],
  ]) {
    document.getElementById(`failure-${part}`).textContent = text ?? "";
    document.getElementById(`failure-${part}-part`).hidden = !text;
  }
  const next = document.getElementById("landing-next");
  drawInline(next, copy.next ?? "");
  next.hidden = !copy.next;
}

// Makes that Harness the Completer source. The landing and header paint from
// the opening `ReloadChat` pushes. The click never starts sign-in. The Harness
// authenticates in the user's terminal, and fidget holds no credential.
function connect(harness, label) {
  // Nothing is repainted here: the pick goes through `SettingsSession::apply`,
  // whose `ReloadChat` pushes a full opening to the `chat-opening` listener.
  // A second read from this side would race that push.
  invoke("select_harness", { harness, instance }).catch((why) => {
    // No opening follows a refusal, so the note is the status and has to be seen.
    holdLogAtTop = false;
    console.error(`connect failed:`, why);
    note(`无法连接到 ${label}：${why}。`);
  });
}

for (const btn of document.querySelectorAll(".connect-btn")) {
  // The button sits in the log, so the focus a click gives it scrolls the
  // landing status off the top.
  btn.addEventListener("mousedown", (event) => {
    event.preventDefault();
  });
  btn.addEventListener("click", () => {
    holdLogAtTop = true;
    log.scrollTop = 0;
    connect(btn.dataset.harness, btn.querySelector(".connect-label").textContent);
  });
}

// Retry is the same pick on the Harness already picked. It re-asks for a
// session, which is how a login run in a terminal is proved.
retry.addEventListener("click", () => {
  connect(lastOpening.harness_name, harnessDisplayName(lastOpening));
});

const settingsBtn = document.getElementById("settings-btn");
if (settingsBtn) {
  settingsBtn.addEventListener("click", () => {
    invoke("show_ai_source").catch((err) => {
      console.error("Failed to open Settings:", err);
    });
  });
}

// Which tab is showing. The conversation and the prompt behind it are the two
// things this window holds, and they do not fit one above the other at 420
// points (`chat.rs`).
function showTab(name) {
  const prompt = name === "prompt";
  log.hidden = prompt;
  composer.hidden = prompt;
  promptTab.hidden = !prompt;
  for (const [id, on] of [
    ["tab-chat", !prompt],
    ["tab-prompt", prompt],
  ]) {
    const tab = document.getElementById(id);
    tab.setAttribute("aria-selected", String(on));
  }
  if (prompt) {
    promptText.focus();
  }
}

document.getElementById("tab-chat").addEventListener("click", () => showTab("chat"));
document.getElementById("tab-prompt").addEventListener("click", () => showTab("prompt"));

// The Instance Prompt as the Shell last told us it stands. An opening pushed
// while the user is mid-sentence must not take the sentence: only text that
// still matches what was saved is replaced.
let savedPrompt = "";

// Whether the Save button is asking for confirmation rather than offering to
// save. Saving throws the session away, so the second click does it, and never
// a keystroke, which would wipe the conversation mid-sentence.
function askingToSave(asking) {
  promptSave.hidden = asking;
  promptConfirm.hidden = !asking;
  promptCancel.hidden = !asking;
  // Discard is a dirty-pair twin of Save, not of Cancel: Cancel aborts the
  // confirm, Discard would restore the field mid-ask and compete with it.
  promptDiscard.hidden = asking;
  syncPromptActions();
}

function promptDirty() {
  return promptText.value !== savedPrompt;
}

// Disabled until the field differs from what the Shell last saved, so a clean
// Save cannot wipe the session for no change.
function syncPromptActions() {
  const confirming = !promptConfirm.hidden;
  const dirty = promptDirty();
  promptSave.disabled = confirming || !dirty;
  promptDiscard.disabled = confirming || !dirty;
}

function fillFrozen(id, text) {
  const el = document.getElementById(id);
  const written = (text ?? "").trim();
  el.classList.toggle("is-empty", !written);
  // "Empty", not a collapsed box: Blank AI empties a layer rather than hiding it.
  el.textContent = written || "空";
}

function showPrompt(opening) {
  fillFrozen("instructions", opening.instructions);
  fillFrozen("personality", opening.personality);
  // Said before it is hit as well as in the refusal after: the Shell owns the
  // number, so the tab reads it rather than restating it.
  document.getElementById("prompt-limit").textContent = opening.prompt_limit;
  if (promptText.value === savedPrompt) {
    promptText.value = opening.instance_prompt;
  }
  savedPrompt = opening.instance_prompt;
  syncPromptActions();
}

promptText.addEventListener("input", syncPromptActions);
promptText.addEventListener("change", syncPromptActions);

promptSave.addEventListener("click", () => {
  if (!promptDirty()) {
    return;
  }
  promptSaid.textContent = "";
  askingToSave(true);
});

promptDiscard.addEventListener("click", () => {
  promptText.value = savedPrompt;
  promptSaid.textContent = "";
  askingToSave(false);
});

promptCancel.addEventListener("click", () => askingToSave(false));

promptConfirm.addEventListener("click", () => {
  askingToSave(false);
  // Refused by the Shell rather than cut here: the bound is one number, in one
  // place, and the words that did not fit are still in the box to be cut by
  // the person who wrote them.
  invoke("chat_prompt", { instance, text: promptText.value })
    .then(() => {
      savedPrompt = promptText.value.trim();
      promptText.value = savedPrompt;
      promptSaid.textContent = "已保存。";
      // The log is cleared by `chat-session`: saving reopens the session, and
      // that event is the one place a replacement is drawn.
      syncPromptActions();
    })
    .catch((why) => {
      promptSaid.textContent = String(why);
      syncPromptActions();
    });
});

function paintOpening(opening) {
  showWho(opening);
  attached(opening);
  showPrompt(opening);
}

function showWho(opening) {
  them = opening.name;
  document.getElementById("name").textContent = opening.name;
  document.getElementById("character").textContent = opening.character;
  // Refilled on every opening, not only the first: the Completer source can
  // move, and a mode label that keeps the mode it opened with is a lie.
  drawInline(document.getElementById("mind-text"), mindLine(opening));
  for (const node of document.querySelectorAll(".i-name")) {
    node.textContent = opening.name;
  }
  for (const node of document.querySelectorAll(".i-character")) {
    node.textContent = opening.character;
  }
  if (!line.disabled) {
    line.placeholder = composerPlaceholder(opening);
  }
}

// A textarea does not submit on Enter. Enter still sends, the whole muscle
// memory of this window; Shift+Enter types the newline. `isComposing` is the
// IME's Enter accepting a candidate, and sending there would cut the word.
line.addEventListener("keydown", (event) => {
  if (recall.consume(event, line)) {
    return;
  }
  if (event.key !== "Enter" || event.shiftKey || event.isComposing) {
    return;
  }
  // Otherwise the newline lands in the field as well as sending the turn.
  event.preventDefault();
  composer.requestSubmit();
});

composer.addEventListener("submit", (event) => {
  event.preventDefault();
  const text = line.value.trim();
  if (!text) {
    return;
  }

  // Asked again on every send rather than subscribed to: a Completer attached
  // in Settings while this window is open has to reach it, and nothing else
  // here needs to know the moment it changes.
  invoke("chat_opening", { instance })
    .then((opening) => {
      // The header too, not only whether anything can answer: this opening is
      // where a Harness that came up after the window opened is noticed, and a
      // header still saying `not running` over a live session is a lie.
      showWho(opening);
      if (!attached(opening)) {
        return;
      }
      line.value = "";
      thinking.landed();
      const turn = turns.typed();
      turn.you = said("你", text, "you");
      recall.release();
      turn.them = opening_answer();
      return invoke("chat_send", { instance, text }).catch((why) => {
        drop(turn);
        throw why;
      });
    })
    .catch((why) => {
      console.error("chat: the line did not reach the frame loop:", why);
      note("没能送达。");
    });
});

// A line that will never be answered takes its rows with it, rather than
// leaving the user looking at a question in the log that nothing is working on.
function drop(turn) {
  turns.drop(turn);
  endPhase(turn.them);
  turn.you.remove();
  turn.them.remove();
}

// The session behind this window was replaced, and the Shell says why. The rows
// go: a transcript above the composer claims that what answers next has read
// it. A note in their place, or the log reads as the app losing the conversation.
function newSession(why) {
  // Keeping `empty` is not tidiness: the empty-state panel is a child of the
  // log, and `attached()` reaches into it by id on every opening. Sweeping it
  // out with the rows leaves that lookup dereferencing null.
  disarmPhase();
  log.replaceChildren(empty);
  recall.release();
  thinking.clear();
  thinkingRows.clear();
  // The log no longer holds these rows. Leaving the map would update a
  // detached node the next time that call id arrived.
  toolRows.clear();
  // Not a child of the log, so replacing the rows above does not clear it.
  showPlan([]);
  turns.clear();
  asks.clear();
  // A boundary is where a stamp should say the hour again rather than count
  // minutes from a line that is no longer on screen.
  previousAt = null;
  note(`新会话——${why}。之前说过的内容不在里面。`);
}

// A loaded session's replay sits above the live log, in session order, with no
// stamps because it carries no time. Its replies are not turns. A plan stays in
// the log, and a second copy from `chat_ready` replaces the block already drawn.
let restoredBlock = [];

function foldShut(cls, title, body, draw) {
  const row = foldRow(cls, title);
  draw(row.querySelector(".said"), body);
  fold(row, false);
  const toggle = row.querySelector(".thinking-toggle");
  toggle.addEventListener("click", () => fold(row, toggle.getAttribute("aria-expanded") !== "true"));
  return row;
}

// The Harness title as sent. CSS holds the handle to one line; the label's
// `title` attribute keeps the whole text on hover.
function toolLabel(entry) {
  return [entry.title || entry.name || entry.kind || "工具调用", entry.status].filter(Boolean).join(" · ");
}

// The one `stripUnsafe` pass for a tool payload, where it enters (live or
// replay). Every string inside, raw JSON included, comes out clean.
function cleanTool(value) {
  if (typeof value === "string") return stripUnsafe(value);
  if (Array.isArray(value)) return value.map(cleanTool);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([key, inner]) => [key, cleanTool(inner)]));
  }
  return value;
}

// One line per thing a tool call carried. Text is drawn as
// written. A mark is Markdown, so its links open. Live and replay share this.
function toolPiece(piece) {
  const line = el(piece.type === "diff" || piece.type === "terminal" ? "tool-piece tool-name" : "tool-piece");
  switch (piece.type) {
    case "diff":
      line.textContent = `${piece.path} (+${piece.added}/-${piece.removed}${
        piece.approximate ? "，近似值" : ""
      }) · 未绘制完整差异`;
      break;
    case "terminal":
      line.textContent = piece.label;
      break;
    case "mark":
      drawThought(line, piece.markdown);
      break;
    default:
      line.textContent = piece.text;
  }
  return line;
}

// A title the handle cannot show whole (cut off, or multi-line) goes into the
// details too. Raw input and output draw as the ask card's fence.
function toolDetails(entry, cut) {
  const details = [];
  if (entry.title && (cut || /[\r\n]/.test(entry.title))) {
    const title = el("tool-piece");
    title.textContent = entry.title;
    details.push(title);
  }
  const places = (entry.locations || []).filter((at) => String(at.path ?? "").trim()).map((at) => {
    const line = el("tool-piece tool-location");
    const path = at.path;
    line.textContent = at.line == null ? path : `${path}:${at.line}`;
    return line;
  });
  details.push(...places, ...(entry.content || []).map(toolPiece).filter((piece) => piece.textContent.trim()));
  for (const key of ["rawInput", "rawOutput"]) {
    if (entry[key] == null) continue;
    for (const { text } of inputMarkdown(entry[key])) {
      const block = el(`tool-piece tool-${key === "rawInput" ? "input" : "output"}`);
      drawReply(block, text);
      details.push(block);
    }
  }
  return details;
}

// Whether the handle cuts the title off is a layout fact, so it is measured
// once the row is laid out and again whenever the handle changes width.
const toolFit = new ResizeObserver((seen) => {
  for (const { target } of seen) {
    const row = target.closest(".row.tool");
    if (!row?.toolEntry) continue;
    const cut = target.scrollWidth > target.clientWidth;
    if (cut !== Boolean(row.toolCut)) paintTool(row, row.toolEntry, cut);
  }
});

function paintTool(row, entry, cut = Boolean(row.toolCut)) {
  row.toolEntry = entry;
  row.toolCut = cut;
  const details = toolDetails(entry, cut);
  const priorToggle = row.querySelector(".thinking-toggle");
  const wasOpen = priorToggle?.getAttribute("aria-expanded") === "true";
  const wasFocused = document.activeElement === priorToggle;
  const priorLabel = row.querySelector(".tool-handle");
  if (priorLabel) toolFit.unobserve(priorLabel);
  const label = el("who-label tool-handle");
  label.textContent = toolLabel(entry);
  label.title = label.textContent;
  toolFit.observe(label);
  if (!details.length) {
    const heading = el("who");
    heading.append(label);
    row.replaceChildren(heading);
    return;
  }
  const toggle = el("who thinking-toggle", "button");
  toggle.type = "button";
  toggle.append(label);
  const body = el("said");
  body.append(...details);
  row.replaceChildren(toggle, body);
  fold(row, wasOpen);
  toggle.addEventListener("click", () => fold(row, toggle.getAttribute("aria-expanded") !== "true"));
  if (wasFocused) toggle.focus();
}

function toolRow(cls, entry) {
  const row = el(`row thinking ${cls}`);
  paintTool(row, entry);
  return row;
}

function hearTool(payload) {
  if (!payload?.id) {
    return;
  }
  payload = cleanTool(payload);
  const held = toolRows.get(payload.id);
  const prior = held?.entry ?? { title: "", name: null, kind: null, status: null, rawInput: null, rawOutput: null, locations: [], content: [] };
  const entry = {
    title: payload.title ?? prior.title,
    name: payload.name ?? prior.name,
    kind: payload.kind ?? prior.kind,
    status: payload.status ?? prior.status,
    rawInput: payload.rawInput ?? prior.rawInput,
    rawOutput: payload.rawOutput ?? prior.rawOutput,
    locations: payload.locations ?? prior.locations,
    content: payload.content ?? prior.content,
  };
  const row = held?.row;
  if (!row) {
    const created = toolRow("tool", entry);
    toolRows.set(payload.id, { row: created, entry });
    add(created);
    lowerCaret();
    return;
  }
  toolRows.set(payload.id, { row, entry });
  paintTool(row, entry);
}

const RESTORED_ROWS = {
  // The line the user typed, drawn as their row is, ahead of the folded frame
  // it was sent in. It carries no stamp: the replay has no time.
  typed: (entry) => {
    const row = el("row you restored");
    const cluster = el("who");
    const label = el("who-label");
    label.textContent = "你";
    cluster.append(label);
    const body = el("said");
    body.textContent = entry.text;
    row.append(cluster, body);
    return row;
  },
  prompt: (entry) => foldShut("restored prompt", "提示词", entry.text, drawThought),
  thought: (entry) => foldShut("restored thought", "思考中", entry.text, drawThought),
  tool_call: (entry) => toolRow("restored tool", cleanTool(entry)),
  plan: (entry) => {
    const row = el("row restored plan-steps");
    const label = el("who-label");
    label.textContent = "计划";
    const body = el("said plan");
    row.append(label, body);
    body.append(...stepRows(planSteps(entry.steps)));
    return row;
  },
  reply: (entry) => {
    const row = el("row them restored");
    const cluster = el("who");
    const label = el("who-label i-name");
    label.textContent = them;
    cluster.append(label);
    const body = el("said md");
    drawReply(body, entry.text);
    row.append(cluster, body);
    return row;
  },
};

function restored(history) {
  for (const node of restoredBlock) {
    node.remove();
  }
  const rows = history.flatMap((entry) => RESTORED_ROWS[entry.type]?.(entry) ?? []);
  if (!rows.length) {
    restoredBlock = [];
    return;
  }
  const heading = el("note");
  heading.textContent = "本次会话更早的内容。";
  restoredBlock = [heading, ...rows];
  empty.after(...restoredBlock);
  log.scrollTop = holdLogAtTop ? 0 : log.scrollHeight;
}

// Caffeinate lives in the shell. A click only asks, and the next event paints the
// button, so the menu and the button always agree.
function paintCaffeinate(field) {
  const model = cupModel(field);
  if (!model) {
    caffeinate.hidden = true;
    return;
  }
  caffeinate.hidden = false;
  caffeinate.disabled = model.disabled;
  caffeinate.title = model.title;
  caffeinate.classList.toggle("on", model.on);
  caffeinate.setAttribute("aria-pressed", model.on ? "true" : "false");
  caffeinateLabel.textContent = model.label ?? "";
  caffeinateLabel.hidden = !model.label;
}

caffeinate.addEventListener("click", () => {
  invoke("toggle_caffeinate").catch((why) => {
    console.error("chat: caffeinate could not be toggled:", why);
  });
});

async function start() {
  // Addressed to this window's label. Not optional: a listener registered with
  // no target is an `Any` listener that hears every emit, so two Chat surfaces
  // would each render the other's answers.
  await listen(
    "chat",
    ({ payload }) => {
      if (payload.you) {
        const turn = turns.typed();
        turn.you = said("你", payload.said ?? "", "you", payload.at);
        turn.them = opening_answer();
        // A typed turn starts clean. Calls kept for an unprompted row stay.
        armPhase(turn.them, true);
        return;
      }
      if (payload.thought) {
        thinking.kept(payload.said ?? "", payload.at);
        hearPhase({ type: "news", at: Date.now() });
        return;
      }
      if (payload.busy) {
        const refused = turns.popNewest();
        if (refused) {
          drop(refused);
        }
        note("还在回答上一条——等它送达后再问。");
        return;
      }
      thinking.landed();
      const outcome = turns.settle(payload);
      if (outcome.action === "orphan") {
        // An answer with no question in this window: the Instance was asked
        // somewhere else, or this window opened after the line was sent.
        const label = payload.reacting_to ? `${them} · ${payload.reacting_to}` : them;
        said(label, outcome.said, "them", payload.at);
        return;
      }
      // Attach notices are not turn settlements; the row stays across turns.
      if (outcome.action === "notice") {
        note(outcome.note);
        return;
      }
      const turn = outcome.turn;
      if (!turn.them) {
        turn.them = said(`${them} · ${payload.reacting_to || "主动发起"}`, "", "them", payload.at);
        armPhase(turn.them);
      } else {
        hearPhase({ type: "news", at: Date.now() });
      }
      if (outcome.action === "dialogue") {
        arrived(turn.them, outcome.said);
        if (!payload.streaming && outcome.reacting_to) {
          const label = turn.them.querySelector(".who-label");
          if (label) {
            label.textContent = `${them} · ${outcome.reacting_to}`;
          }
        }
        if (!payload.streaming) {
          settled(turn.them);
        }
      } else if (outcome.action === "failure") {
        if (turn.alreadyHasDialogueAhead) {
          settled(turn.them);
          note(`Harness 出错：${outcome.said}`);
        } else {
          endPhase(turn.them);
          turn.them.remove();
          harnessError(outcome.said);
        }
      } else if (outcome.action === "error") {
        if (turn.alreadyHasDialogueAhead) {
          settled(turn.them);
          note(outcome.note);
        } else {
          endPhase(turn.them);
          turn.them.remove();
          note(outcome.note);
        }
      } else if (outcome.action === "preempted") {
        settled(turn.them);
        turn.them.remove();
        note(outcome.note);
      } else if (outcome.action === "silent") {
        settled(turn.them);
      } else {
        if (turn.alreadyHasDialogueAhead) {
          settled(turn.them);
        } else {
          endPhase(turn.them);
          turn.them.remove();
        }
        note(MISSING_ANSWER);
      }
    },
    { target: chat.label },
  );

  await listen(
    "chat-thought",
    ({ payload }) => {
      thinking.thought(payload);
      hearPhase({ type: "news", at: Date.now() });
    },
    { target: chat.label },
  );

  await listen(
    "chat-plan",
    ({ payload }) => {
      showPlan(planSteps(payload));
      hearPhase({ type: "news", at: Date.now() });
    },
    { target: chat.label },
  );

  await listen(
    "chat-tool",
    ({ payload }) => {
      hearPhase({
        type: "tool",
        at: Date.now(),
        id: payload.id,
        title: payload.title,
        status: payload.status,
      });
      hearTool(payload);
    },
    { target: chat.label },
  );

  await listen(
    "chat-heard",
    () => {
      hearPhase({ type: "news", at: Date.now() });
    },
    { target: chat.label },
  );

  await listen(
    "chat-permission",
    ({ payload }) => {
      asked(payload);
      hearPhase({ type: "news", at: Date.now() });
    },
    { target: chat.label },
  );

  await listen(
    "chat-elicitation",
    ({ payload }) => {
      elicited(payload);
      hearPhase({ type: "news", at: Date.now() });
    },
    { target: chat.label },
  );

  await listen(
    "chat-permission-settled",
    ({ payload }) => {
      retire(payload.request, payload.option);
      hearPhase({ type: "news", at: Date.now() });
    },
    { target: chat.label },
  );

  await listen(
    "chat-status",
    ({ payload }) => {
      status = payload;
      const ms = payload.wake_ms ?? null;
      wakeAt = ms === null ? null : performance.now() + ms;
      paint();
    },
    { target: chat.label },
  );

  await listen(
    "chat-restored",
    ({ payload }) => {
      restored(payload);
    },
    { target: chat.label },
  );

  await listen(
    "chat-session",
    ({ payload }) => {
      newSession(payload);
    },
    { target: chat.label },
  );

  await listen(
    "names-hint",
    ({ payload }) => {
      paintNames(names.receive(payload));
    },
    { target: chat.label },
  );

  // Full opening, not only name and Character: a Director or Completer-source
  // change has to re-run `attached()` on a window that is already listening.
  await listen(
    "chat-opening",
    ({ payload }) => {
      paintOpening(payload);
    },
    { target: chat.label },
  );

  await listen(
    "chat-ui",
    ({ payload }) => {
      applyChatUiClass(document.documentElement, payload);
    },
    { target: chat.label },
  );

  await listen(
    "chat-appearance",
    ({ payload }) => {
      applyChatAppearance(payload);
    },
    { target: chat.label },
  );

  await listen(
    "caffeinate",
    ({ payload }) => {
      paintCaffeinate(payload);
    },
    { target: chat.label },
  );
  invoke("caffeinate_view")
    .then(paintCaffeinate)
    .catch((why) => {
      console.error("chat: the caffeinate button could not read Caffeinate:", why);
    });

  // Both listeners are up, so the state as it stands can be asked for. The bar
  // is pushed on change and a window opened between two of them would sit at
  // dashes until the sprite next did something different.
  invoke("chat_ready", { instance }).catch((why) => {
    console.error("chat: the status bar could not ask for a first push:", why);
  });

  const opening = await invoke("chat_opening", { instance });

  // Apply Chat UI design immediately to prevent FOUC.
  applyChatUiClass(document.documentElement, opening.chat_ui || "minimal");
  applyPlatform(document.documentElement, opening.platform);
  applyChatAppearance(opening.chat_appearance);

  paintOpening(opening);
  await listen(
    "tauri://focus",
    async () => {
      try {
        const opening = await invoke("chat_opening", { instance });
        if (!signingIn) paintOpening(opening);
      } catch (why) {
        console.error("chat: this opening could not be refreshed:", why);
      }
    },
    { target: chat.label },
  );
  line.focus();
}

// Only the countdown moves between pushes, and it moves once a second.
paint();
setInterval(paint, 1000);

start().catch((why) => {
  // Not knowing who this window belongs to or whether anything can answer
  // makes it a field that takes lines nobody reads, so say so rather than
  // showing an empty log.
  console.error("fidget could not open the Chat surface:", why);
  note("这个窗口连不上 Fidget。");
});
