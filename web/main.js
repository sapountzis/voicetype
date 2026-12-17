const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

function showTab(name) {
  $("tab-history").classList.toggle("on", name === "history");
  $("tab-settings").classList.toggle("on", name === "settings");
  $("history").hidden = name !== "history";
  $("settings").hidden = name !== "settings";
  if (name === "history") $("list").focus();
}
$("tab-history").onclick = () => showTab("history");
$("tab-settings").onclick = () => showTab("settings");

let entries = [];
let selected = null; // entry id

const DAY = 86_400_000;
const startOfDay = (d) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
const hhmm = (d) => d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });

function dayName(d) {
  const diff = Math.round((startOfDay(new Date()) - startOfDay(d)) / DAY);
  if (diff === 0) return "Today";
  if (diff === 1) return "Yesterday";
  return d.toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" }).replace(",", "");
}

function length(ms) {
  const s = Math.round(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

function countLabel(n, noun) {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

let refresh = 0;
const issues = new Map();
function report(area, message) {
  if (message) issues.set(area, message);
  else issues.delete(area);
  $("service-message").textContent = [...issues.values()][0] ?? "";
  $("service-error").hidden = !issues.size;
}

$("reload").onclick = () => {
  loadHistory(false);
  loadSettings();
};

async function loadHistory(fresh) {
  const generation = ++refresh;
  const before = entries[0]?.id;
  let open;
  try {
    const updated = await invoke("history_list");
    if (generation !== refresh) return;
    open = current();
    entries = updated;
    report("history", null);
  } catch {
    if (generation === refresh) report("history", "History unavailable. Check the speech service and retry.");
    return;
  }
  const top = entries[0]?.id;
  const arrived = fresh && top !== undefined && top > (before ?? 0);
  const follow = arrived && entries[0].desktop && selected === before;
  if (follow) selected = top;
  if (!entries.some((e) => e.id === selected)) selected = entries[0]?.id ?? null;
  try {
    const list = $("list");
    const anchor = !follow && [...list.querySelectorAll(".item")].find((row) =>
      row.getBoundingClientRect().bottom > list.getBoundingClientRect().top);
    const y = anchor && anchor.getBoundingClientRect().top;
    renderList(arrived ? top : null);
    const restored = anchor && list.querySelector(`.item[data-id="${anchor.dataset.id}"]`);
    if (restored) list.scrollTop += restored.getBoundingClientRect().top - y;
    // Leave selection ranges, pending Delete and detail scroll intact.
    if (!fresh || open?.id !== selected || open?.text !== current()?.text) renderDetail();
  } catch {
    window.diagnostics.report("history_render_failed");
  }
}

function renderList(newId) {
  const list = $("list");
  list.replaceChildren();
  let group = null;
  for (const e of entries) {
    const d = new Date(e.time * 1000);
    const name = dayName(d);
    if (name !== group) {
      group = name;
      const g = document.createElement("div");
      g.className = "grp";
      g.textContent = name;
      list.append(g);
    }
    const row = document.createElement("div");
    row.className = "item" + (e.id === selected ? " sel" : "") + (e.id === newId ? " new" : "");
    row.dataset.id = e.id;
    row.innerHTML = `<span class="t"></span><span class="s"></span>`;
    row.children[0].textContent = `${hhmm(d)} · ${e.desktop ? "Desktop" : "Other app"}`;
    row.children[1].textContent = e.text.split("\n")[0];
    row.onclick = () => select(e.id);
    list.append(row);
    if (e.id === newId) requestAnimationFrame(() => requestAnimationFrame(() => row.classList.remove("new")));
  }
  $("history").classList.toggle("is-empty", entries.length === 0);
}

function current() {
  return entries.find((e) => e.id === selected);
}

function renderDetail() {
  disarm();
  const e = current();
  $("meta").innerHTML = e ? `<span class="when"></span><span class="stats"></span>` : "";
  if (e) {
    $("meta").children[0].textContent = `${dayName(new Date(e.time * 1000))} ${hhmm(new Date(e.time * 1000))}`;
    const words = e.text.split(/\s+/).filter(Boolean).length;
    $("meta").children[1].textContent = `${e.desktop ? "Desktop" : "Other app"} · ${length(e.duration_ms)} · ${countLabel(words, "word")}`;
  }
  $("full").textContent = e ? e.text : "";
}

function select(id) {
  selected = id;
  document.querySelectorAll(".item").forEach((r) => r.classList.toggle("sel", Number(r.dataset.id) === id));
  document.querySelector(".item.sel")?.scrollIntoView({ block: "nearest" });
  renderDetail();
}

function move(to) {
  if (!entries.length) return;
  const i = entries.findIndex((e) => e.id === selected);
  const n = to === "first" ? 0 : to === "last" ? entries.length - 1 : Math.max(0, Math.min(entries.length - 1, i + to));
  select(entries[n].id);
}

async function copy(text) {
  try {
    await invoke("plugin:clipboard-manager|write_text", { text });
  } catch {
    window.diagnostics.report("copy_failed");
    return;
  }
  const b = $("copy");
  b.textContent = "Copied";
  setTimeout(() => (b.textContent = "Copy"), 1200);
}
$("copy").onclick = () => current() && copy(current().text);

let armTimer = null;
function disarm() {
  clearTimeout(armTimer);
  armTimer = null;
  $("delete").classList.remove("armed");
  $("delete").textContent = "Delete";
}
async function del() {
  const e = current();
  if (!e) return;
  if (!armTimer) {
    $("delete").classList.add("armed");
    $("delete").textContent = "Delete?";
    armTimer = setTimeout(disarm, 3000);
    return;
  }
  disarm();
  const i = entries.indexOf(e);
  const next = entries[i + 1] ?? entries[i - 1];
  document.querySelector(`.item[data-id="${e.id}"]`)?.classList.add("gone");
  await new Promise((r) => setTimeout(r, 150));
  if (selected === e.id) selected = next?.id ?? null;
  try {
    await invoke("history_delete", { id: e.id });
    report("delete", null);
  } catch {
    selected = e.id;
    report("delete", "Could not confirm deletion. Check History before trying again.");
  }
  await loadHistory(false);
}
$("delete").onclick = del;

$("retry").onclick = () => invoke("retry");
// the status bar uses the tray's status wording
const STATUS = { Idle: "Ready", Recording: "Recording", Transcribing: "Transcribing…" };
function showPhase(p) {
  $("retry").disabled = p !== "Idle";
  $("status").textContent = STATUS[p];
  $("statusbar").dataset.phase = p;
}
Promise.all([
  listen("phase", (e) => showPhase(e.payload)),
  listen("history-changed", () => {
    loadHistory(true);
    loadSettings();
  }),
  invoke("get_phase").then(showPhase),
]).then(() => window.diagnostics.report("ready"));

document.addEventListener("keydown", (e) => {
  if (capturing) return;
  if (e.ctrlKey && e.key === "1") return showTab("history");
  if (e.ctrlKey && e.key === "2") return showTab("settings");
  if (e.key === "Escape") return invoke("hide_main");
  if ($("history").hidden) return;
  const keys = { ArrowUp: -1, ArrowDown: 1, Home: "first", End: "last" };
  if (e.key in keys) {
    e.preventDefault();
    return move(keys[e.key]);
  }
  if (e.ctrlKey && e.key === "c" && !window.getSelection().toString() && current()) {
    e.preventDefault();
    return copy(current().text);
  }
  if (e.key === "Delete") return del();
});

let hotkey = "Ctrl+Space";
let capturing = false;
const MODIFIERS = ["Control", "Shift", "Alt", "Meta", "Super", "OS", "AltGraph"];

function keycap(key) {
  const k = document.createElement("kbd");
  k.textContent = key;
  return k;
}

function showHotkey(error) {
  $("hotkey").textContent = hotkey;
  $("hotkey").classList.remove("capturing");
  document.querySelectorAll(".hk").forEach((s) => s.replaceChildren(...hotkey.split("+").map(keycap)));
  const note = $("hotkey-note");
  note.textContent = error ?? "Starts and stops dictation anywhere.";
  note.classList.toggle("error", !!error);
}

function startCapture() {
  if (capturing) return;
  capturing = true;
  invoke("hotkey_pause");
  $("hotkey").textContent = "Press a shortcut… (Esc to cancel)";
  $("hotkey").classList.add("capturing");
}

async function endCapture(error) {
  if (!capturing) return;
  capturing = false;
  if (error === undefined) {
    const result = await invoke("hotkey_resume").then(() => null, (e) => e);
    return showHotkey(result ?? undefined);
  }
  showHotkey(error);
}

function keyName(code) {
  if (code.startsWith("Key")) return code.slice(3);
  if (code.startsWith("Digit")) return code.slice(5);
  return code;
}

$("hotkey").onclick = startCapture;
$("hotkey").onkeydown = async (e) => {
  if (!capturing) {
    if (e.key === "Enter") {
      e.preventDefault();
      startCapture();
    }
    return;
  }
  e.preventDefault();
  e.stopPropagation();
  if (e.key === "Escape") return endCapture();
  if (MODIFIERS.includes(e.key)) return;
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Super"].filter(Boolean);
  if (!mods.length || (mods.length === 1 && mods[0] === "Shift")) {
    $("hotkey-note").textContent = "Add Ctrl, Alt or Super";
    return;
  }
  const combo = [...mods, keyName(e.code)].join("+");
  capturing = false;
  try {
    await invoke("hotkey_set", { hotkey: combo });
    hotkey = combo;
    showHotkey();
  } catch (err) {
    showHotkey(err);
  }
};
$("hotkey").onblur = () => endCapture();

let saveTimer = null;
let dirty = false;

function terms(text) {
  return text.split("\n").map((l) => l.trim()).filter((l) => l && !l.startsWith("#")).length;
}

async function saveVocabulary() {
  clearTimeout(saveTimer);
  if (!dirty) return;
  const content = $("vocabulary").value;
  try {
    await invoke("vocabulary_set", { content });
    if ($("vocabulary").value !== content) return;
    dirty = false;
    $("vocab-next").hidden = true;
    const s = $("saved");
    s.className = "saved on";
    s.textContent = "· Saved";
    setTimeout(() => s.classList.remove("on"), 1500);
  } catch {
    $("saved").className = "saved error";
    $("saved").textContent = "· Couldn't save";
  }
}

$("vocabulary").oninput = () => {
  dirty = true;
  $("terms").textContent = countLabel(terms($("vocabulary").value), "term");
  $("vocab-next").hidden = false;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(saveVocabulary, 600);
};
document.addEventListener("visibilitychange", () => document.hidden && saveVocabulary());
window.addEventListener("blur", saveVocabulary);

$("login").onchange = async (e) => {
  try {
    await invoke("start_at_login_set", { on: e.target.checked });
  } catch {
    e.target.checked = !e.target.checked;
  }
};

$("sharing").onchange = async (e) => {
  const toggle = e.target;
  const error = $("sharing-error");
  toggle.disabled = true;
  error.hidden = true;
  try {
    await invoke("sharing_set", { on: toggle.checked });
  } catch (reason) {
    toggle.checked = !toggle.checked;
    error.textContent = String(reason);
    error.hidden = false;
  } finally {
    toggle.disabled = false;
  }
};

async function loadSettings() {
  const s = await invoke("settings_get").catch(() => null);
  if (!s || capturing) return;
  hotkey = s.hotkey;
  showHotkey(s.hotkey_error ?? undefined);
  $("login").checked = s.start_at_login;
  $("sharing").checked = s.sharing;
  $("sharing").disabled = false;
  const vocabulary = await invoke("vocabulary_get").catch(() => null);
  $("vocabulary").disabled = vocabulary === null && !dirty;
  report("vocabulary", vocabulary === null ? "Vocabulary unavailable. Check the speech service and retry." : null);
  if (vocabulary !== null && !dirty && $("vocabulary").value !== vocabulary) {
    $("vocabulary").value = vocabulary;
  }
  $("terms").textContent = countLabel(terms($("vocabulary").value), "term");
}
loadSettings();
loadHistory(false);
$("list").focus();
