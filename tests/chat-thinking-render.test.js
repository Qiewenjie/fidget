// The Chat surface itself, driven headless the way chat-header-wrap.test.js
// drives it: a typed turn, a thought streaming into the log, the reply landing.
// The rule is chat-thinking.test.js; this checks the rows it draws, and where.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { chromeSkip, probePage } from "./chrome-cdp.js";
import { pageWait } from "./page-wait.js";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));

const OPENING = {
  name: "Buddy Bot",
  character: "Buddy Bot",
  configured: true,
  enabled: true,
  harness: { name: "claude", session: "fd4be1a2", alive: true, missing: false, initializing: false, login: null },
  model: "",
  host: "",
  chat_ui: "minimal",
  login: null,
  harness_name: "claude",
  instructions: "",
  personality: "",
  instance_prompt: "",
  prompt_limit: 2000,
};

function drive() {
  const stub = `
<script>
  ${pageWait()}
  const heard = {};
  window.__TAURI__ = {
    core: {
      invoke(name) {
        if (name === "chat_opening") return Promise.resolve(${JSON.stringify(OPENING)});
        return Promise.resolve();
      },
    },
    event: {
      listen(name, handler) {
        heard[name] = handler;
        listeningNow(name);
        return Promise.resolve(() => {});
      },
    },
    webviewWindow: { getCurrentWebviewWindow: () => ({ label: "chat-test" }) },
  };
  const emit = (name, payload) => heard[name]({ payload });
  function rows() {
    return [...document.querySelectorAll("#log > .row, #log > .note")].map((row) => {
      const body = row.querySelector(".said");
      const toggle = row.querySelector(".thinking-toggle");
      return {
        kind: row.classList.contains("thinking") ? "thinking" : row.classList.contains("you") ? "you" : row.classList.contains("them") ? "them" : "note",
        label: row.querySelector(".who-label")?.textContent ?? null,
        stamped: Boolean(row.querySelector("time.when")?.dateTime),
        text: body?.textContent ?? row.textContent,
        open: body ? !body.hidden : null,
        expanded: toggle ? toggle.getAttribute("aria-expanded") : null,
      };
    });
  }
  async function run() {
    console.log("__PROBE_READY__");
    await ready("chat-opening");
    await ready("chat-thought");
    await until(() => !document.getElementById("line").disabled);
    const report = {};
    document.getElementById("line").value = "what are you standing on?";
    document.getElementById("composer").requestSubmit();
    await until(() => document.querySelector("#log > .row.them"));
    emit("chat-thought", "Reading the roster");
    emit("chat-thought", "Reading the roster\\nChecking the desk");
    report.streaming = rows();
    emit("chat-thought", "");
    emit("chat", { said: "The desktop floor.", busy: false, reacting_to: null, you: false, at: null, error: null });
    report.landed = rows();
    document.querySelector(".row.thinking .thinking-toggle").click();
    report.expanded = rows();
    emit("chat", { said: "Kept from before", thought: true, busy: false, reacting_to: null, you: false, at: 1700000000000, error: null });
    report.kept = rows().at(-1);
    console.log("__PROBE_RESULT__" + JSON.stringify(report));
  }
  window.addEventListener("load", () => run().catch((why) => {
    console.log("__PROBE_RESULT__" + JSON.stringify({ error: String(why) }));
  }));
</script>`;

  const html = readFileSync(join(SRC, "chat.html"), "utf8").replace(
    "<head>",
    `<head>${stub}`,
  );
  return probePage(html, { args: ["--window-size=420,560"] });
}

test(
  "thinking streams open between the question and the answer, and the answer collapses it",
  { skip: chromeSkip, timeout: 60000 },
  async () => {
    const report = await drive();
    assert.equal(report.error, undefined, report.error);

    const thinking = (text, open, expanded) => ({
      kind: "thinking",
      label: "思考中",
      stamped: true,
      text,
      open,
      expanded,
    });
    const you = { kind: "you", label: "你", stamped: true, text: "what are you standing on?", open: true, expanded: null };
    const said = "Reading the roster\nChecking the desk";

    assert.deepEqual(report.streaming.map((row) => row.kind), ["you", "thinking", "them"]);
    assert.deepEqual(report.streaming.slice(0, 2), [you, thinking(said, true, "true")]);

    assert.deepEqual(report.landed, [
      you,
      thinking(said, false, "false"),
      { kind: "them", label: "Buddy Bot", stamped: true, text: "The desktop floor.", open: true, expanded: null },
    ]);

    assert.deepEqual(report.expanded[1], thinking(said, true, "true"));
    assert.deepEqual(report.kept, thinking("Kept from before", false, "false"));
  },
);
