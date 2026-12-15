// Run with node --test tests/diagnostics.js. No browser or desktop session required.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");

function load(invoke) {
  const handlers = {};
  const window = {
    addEventListener(name, fn) { handlers[name] = fn; },
    __TAURI__: { core: { invoke } },
  };
  runInNewContext(readFileSync("web/diagnostics.js", "utf8"), { window, performance });
  return { handlers, report: window.diagnostics.report };
}

test("reports only safe source coordinates and suppresses repeated errors", () => {
  const calls = [];
  const { handlers } = load(async (command, args) => calls.push([command, args]));
  const error = { filename: "tauri://localhost/main.js", lineno: 12, colno: 3, message: "secret", error: { name: "TypeError" } };
  handlers.error(error);
  handlers.error(error);
  handlers.error({ filename: "/home/secret/path", error: { name: "secret" } });
  handlers.unhandledrejection({ reason: "secret" });
  assert.equal(calls.length, 3);
  assert.equal(calls[0][0], "report_ui");
  assert.equal(calls[0][1].issue.file, "main.js");
  assert.equal(calls[0][1].issue.line, 12);
  assert.equal(calls[2][1].issue.kind, "unhandled_rejection");
  assert.doesNotMatch(JSON.stringify(calls), /secret/);
});

test("a broken diagnostic bridge does not throw or cause an unhandled rejection", () => {
  load(() => { throw Error("offline"); }).report("ready");
  load(async () => { throw Error("offline"); }).report("ready");
});
