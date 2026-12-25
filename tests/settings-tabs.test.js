// The form description lists the tabs, and `selectTab` maps a title onto that
// list. An unknown title opens the first tab.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { selectTab, tabsTheFormDraws } from "../src/settings.js";

// Two files per state. The description keeps the `settings-snapshot-` name and
// the bare `FormDescription` shape that the Rust side's own fixture has, so
// that one drops in here unchanged; the values ride alongside it.
function snapshot(name) {
  const read = (kind) =>
    JSON.parse(readFileSync(new URL(`./fixtures/settings-${kind}-${name}.json`, import.meta.url), "utf8"));
  return { form: read("snapshot"), values: read("values") };
}

const TABS = ["在场", "角色", "AI", "聊天", "隐私", "保持唤醒", "开发"];
const html = readFileSync(new URL("../src/settings.html", import.meta.url), "utf8");

test("the snapshot carries the tabs, in order", () => {
  for (const name of ["modelApi", "harnessDriving"]) {
    // The fixture pins the tabs every platform builds the same, so the
    // platform-shaped ones （在场/隐私/保持唤醒） may be absent from it; what
    // it carries still has to be those tabs, in bar order, and nothing else.
    const titles = snapshot(name).form.tabs.map((tab) => tab.title);
    assert.deepEqual(titles, TABS.filter((title) => titles.includes(title)), name);
    assert.ok(titles.length > 0, name);
  }
});

test("the tab bar is a tablist of buttons over one panel", () => {
  assert.match(html, /<nav[^>]*\brole="tablist"/, "the bar is a nav with the tablist role");
  assert.match(html, /<main[^>]*\brole="tabpanel"/, "the form is the panel the tabs own");

  const tabs = [...html.matchAll(/<button[^>]*\brole="tab"[^>]*>([^<]*)<\/button>/g)].map((match) => match[1]);
  assert.deepEqual(tabs, TABS, "the bar and the form describe different tabs");

  const selected = [...html.matchAll(/\baria-selected="true"/g)];
  assert.equal(selected.length, 1, "exactly one tab opens selected");
});

test("every tab names the panel it opens", () => {
  const controls = [...html.matchAll(/<button[^>]*\brole="tab"[^>]*\baria-controls="([^"]*)"/g)].map(
    (match) => match[1],
  );

  assert.deepEqual(controls, TABS.map(() => "set-panel"));
  assert.match(html, /<main[^>]*\bid="set-panel"/, "the panel the tabs name has to exist");
});

test("the page loads its module as a module and inlines no script", () => {
  assert.match(html, /<script type="module" src="settings\.js"><\/script>/, "the CSP has no unsafe-inline");
  assert.doesNotMatch(html, /<script(?![^>]*\bsrc=)/, "an inline script would be blocked, silently");
  assert.match(html, /<html lang="zh-CN" class="chat-ui-minimal">/, "the design class picks the token set");

  const sheets = [...html.matchAll(/<link rel="stylesheet" href="([^"]+)"/g)].map((match) => match[1]);
  assert.deepEqual(sheets, ["chat-ui.css", "settings.css"], "settings.css reads tokens, so it comes second");
});

test("a tab the form omits stays off the bar", () => {
  const form = {
    tabs: TABS.filter((title) => title !== "保持唤醒").map((title) => ({ title })),
  };
  assert.deepEqual(tabsTheFormDraws(TABS, form), TABS.filter((title) => title !== "保持唤醒"));
});

test("a title picks its tab, and an unknown title picks the first", () => {
  const { form } = snapshot("modelApi");

  for (const [index, tab] of form.tabs.entries()) {
    assert.equal(selectTab(form, tab.title), index);
  }
  assert.equal(selectTab(form, "Completer"), 0, "a renamed tab opens the first one, never an empty panel");
});
