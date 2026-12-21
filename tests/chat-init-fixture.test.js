
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { chromeSkip, probePage } from "./chrome-cdp.js";
import { pageWait } from "./page-wait.js";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));

function opening(harness) {
  return {
    name: "Atlas",
    character: "Buddy Bot",
    configured: true,
    enabled: true,
    harness: { name: "hermes", session: null, alive: false, login: null, ...harness },
    model: "",
    host: "",
    chat_ui: "minimal",
    login: null,
    harness_name: "hermes",
    instructions: "",
    personality: "",
    instance_prompt: "",
    prompt_limit: 2000,
  };
}

function paint(open) {
  const stub = `
<script type="module">
  ${pageWait()}
  const handlers = {};
  window.__invoked = [];
  window.__TAURI__ = {
    core: {
      invoke(name, args) {
        window.__invoked.push({ name, args });
        if (name === "chat_opening") return Promise.resolve(${JSON.stringify(open)});
        return Promise.resolve();
      },
    },
    event: {
      listen(name, handler) {
        handlers[name] = handler;
        listeningNow(name);
        return Promise.resolve(() => {});
      },
    },
    webviewWindow: { getCurrentWebviewWindow: () => ({ label: "chat-test" }) },
  };
  async function drive() {
    console.log("__PROBE_READY__");
    await ready("chat");
    await until(() => !document.getElementById("empty").hidden);
    const landing = document.getElementById("landing");
    const title = document.getElementById("landing-title");
    const lede = document.getElementById("landing-lede");
    const composer = document.getElementById("line");
    const report = {
      landingHidden: landing.hidden,
      dataInitializing: landing.dataset.initializing,
      title: title.textContent,
      lede: lede.textContent,
      composerPlaceholder: composer.placeholder,
      composerDisabled: composer.disabled,
    };
    console.log("__PROBE_RESULT__" + JSON.stringify(report));
  }
  window.addEventListener("load", drive);
</script>`;

  const html = readFileSync(join(SRC, "chat.html"), "utf8").replace(
    "<head>",
    `<head>${stub}`,
  );
  return probePage(html);
}

test("fixture Harness with slow initialize shows starting state", { skip: chromeSkip }, async () => {
  const result = await paint(opening({ initializing: true }));

  assert.equal(result.landingHidden, false, "landing is visible");
  assert.equal(result.dataInitializing, "true", "data-initializing attribute set to true");
  assert.match(result.title, /Initializing Hermes/, "title shows initializing");
  assert.match(result.lede, /starting up/, "lede mentions starting up");
  assert.match(result.lede, /download/i, "lede mentions first-run download");
  assert.match(result.lede, /can take a while/i, "lede does not promise a fixed duration");
  assert.doesNotMatch(result.lede, /\d+\s*[–-]\s*\d+\s*seconds/i, "no fixed second range");
  assert.match(result.lede, /when the Harness answers/, "lede clarifies when ready");
  assert.equal(result.composerPlaceholder, "Starting Hermes…", "composer shows starting placeholder");
  assert.equal(result.composerDisabled, true, "composer is disabled during init");
});
