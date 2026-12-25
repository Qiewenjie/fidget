// A missing launcher, driven through the Chat surface headless the way
// chat-thinking-render.test.js drives a turn. ADR-0035: the error stays up,
// selectable, until an attach answers or the user picks another Harness.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { chromeSkip, probePage } from "./chrome-cdp.js";
import { pageClock } from "./page-clock.js";
import { pageWait } from "./page-wait.js";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));

const opening = (name, harness) => ({
  name: "Buddy Bot",
  character: "Buddy Bot",
  configured: true,
  enabled: true,
  harness: { name, session: null, alive: false, missing: null, initializing: false, failed: null, login: null, ...harness },
  model: "",
  host: "",
  chat_ui: "minimal",
  login: null,
  harness_name: name,
  instructions: "",
  personality: "",
  instance_prompt: "",
  prompt_limit: 2000,
});

const MISSING = opening("claude", { missing: "npx", install: "https://nodejs.org/" });
const RETRYING = opening("claude", { missing: "npx", install: "https://nodejs.org/", initializing: true });
const ANSWERING = opening("claude", { alive: true, session: "fd4be1a2" });
const SWITCHED = opening("hermes", { initializing: true });

function drive() {
  const stub = `
<script>
  ${pageClock()}
  ${pageWait()}
  const heard = {};
  window.__TAURI__ = {
    core: {
      invoke(name) {
        if (name === "chat_opening") return Promise.resolve(${JSON.stringify(MISSING)});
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
  const open = (payload) => heard["chat-opening"]({ payload });
  function selectable(node) {
    for (let at = node; at; at = at.parentElement) {
      const style = getComputedStyle(at);
      if ((style.userSelect || style.webkitUserSelect) === "none") return false;
    }
    return true;
  }
  function seen() {
    const lede = document.getElementById("landing-lede");
    return {
      landing: !document.getElementById("empty").hidden && !document.getElementById("landing").hidden,
      title: document.getElementById("landing-title").textContent,
      lede: lede.textContent,
      links: [...lede.querySelectorAll(".md-link")].map((link) => link.dataset.href),
      select: selectable(lede),
      mind: document.getElementById("mind-text").textContent,
      composer: !document.getElementById("line").disabled,
    };
  }
  async function run() {
    console.log("__PROBE_READY__");
    await ready("chat-opening");
    await until(() => !document.getElementById("landing").hidden);
    const report = { missing: seen() };
    // Fire every timer the page has due in the next twenty seconds: the window
    // a launcher would have to answer in for the error to clear itself.
    window.__advance(20000);
    report.later = seen();
    open(${JSON.stringify(RETRYING)});
    report.retrying = seen();
    open(${JSON.stringify(MISSING)});
    open(${JSON.stringify(ANSWERING)});
    report.answering = seen();
    open(${JSON.stringify(MISSING)});
    open(${JSON.stringify(SWITCHED)});
    report.switched = seen();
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
  "a missing launcher stays on the landing until an attach answers or the Harness changes",
  { skip: chromeSkip, timeout: 60000 },
  async () => {
    const report = await drive();
    assert.equal(report.error, undefined, report.error);

    const missing = {
      landing: true,
      title: "Claude Code needs npx",
      lede: "npx is not installed. Fidget does not bundle npx. Install from https://nodejs.org/. Then press Claude Code again, or pick a different Harness below.",
      links: ["https://nodejs.org/"],
      select: true,
      mind: "claude · npx is not installed",
      composer: false,
    };
    assert.deepEqual(report.missing, missing);
    assert.deepEqual(report.later, missing, "twenty seconds of the page's own time later nothing has cleared it");
    assert.deepEqual(report.retrying, missing, "a retry in flight keeps the error up");

    assert.equal(report.answering.landing, false, "an attach that answers clears it");
    assert.equal(report.answering.composer, true);

    assert.equal(report.switched.landing, true);
    assert.equal(report.switched.title, "正在初始化 Hermes…", "a different Harness replaces it");
    assert.deepEqual(report.switched.links, []);
  },
);
