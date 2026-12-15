// Loaded first in each webview. Never send exception text, URLs, stacks or IPC payloads.
(() => {
  const files = new Set(["main.js", "welcome.js", "indicator.js", "diagnostics.js"]);
  const types = new Set(["TypeError", "ReferenceError", "SyntaxError", "RangeError"]);
  const recent = new Map();

  async function report(kind, details = {}) {
    try {
      const now = performance.now();
      const last = recent.get(kind);
      if (last && last.line === details.line && last.file === details.file && now - last.time < 5000) return;
      recent.set(kind, { time: now, line: details.line, file: details.file });
      await window.__TAURI__.core.invoke("report_ui", { issue: { kind, ...details } });
    } catch {
      // Reporting must never trigger another unhandled rejection.
    }
  }

  window.addEventListener("error", (event) => {
    const file = event.filename?.split("/").pop();
    const type = event.error?.name;
    report("script_error", {
      file: files.has(file) ? file : undefined,
      line: event.lineno,
      column: event.colno,
      exception: types.has(type) ? type : undefined,
    });
  });
  window.addEventListener("unhandledrejection", () => report("unhandled_rejection"));
  window.diagnostics = { report: (kind) => report(kind) };
})();
