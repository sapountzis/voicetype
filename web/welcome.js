const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const button = $("proceed");
const feedback = $("feedback");
const gb = (bytes) => (bytes / 1e9).toFixed(2) + " GB";

function action(label, handle) {
  button.textContent = label;
  button.disabled = false;
  button.onclick = async () => {
    button.disabled = true;
    feedback.className = "";
    try {
      await handle();
    } catch (error) {
      feedback.textContent = String(error);
      feedback.className = "problem";
      button.disabled = false;
    }
  };
}

async function openApp() {
  try {
    await import("./main.js");
  } catch (error) {
    window.diagnostics.report("initialization_failed");
    throw error;
  }
  $("welcome").remove();
  $("workspace").inert = false;
  $("list").focus();
}

function servicePrompt(registered) {
  $("welcome-title").textContent = registered ? "Speech service unavailable" : "Enable the speech service";
  $("intro").textContent = "Dictation uses a service in your systemd user session. Apps on your Linux account can transcribe audio and save text in History, even after you quit Voice Type.";
  feedback.textContent = registered
    ? "Run voicetype doctor to check the service or voicetype sharing on to repair it."
    : "Close this window to leave dictation off. To replace another profile, run voicetype sharing switch.";
  action(registered ? "Retry" : "Enable speech service", () => practice(!registered));
  button.focus();
}

async function practice(enable = false) {
  await invoke("start_desktop", { enable });
  const settings = await invoke("settings_get");
  $("welcome-title").textContent = "Try your first dictation";
  $("intro").textContent = `Press ${settings.hotkey}, speak, then press it again to paste your words here.`;
  $("practice").hidden = false;
  $("autostart").checked = settings.start_at_login;
  const phase = (name) => {
    const message = {
      Idle: "Ready to listen",
      Recording: "Listening…",
      Transcribing: "Writing your words…",
    };
    feedback.textContent = settings.hotkey_error || message[name];
  };
  const unlisten = await listen("phase", (event) => phase(event.payload));
  phase(await invoke("get_phase"));
  $("sample").focus();
  action("Finish", async () => {
    if (settings.start_at_login !== $("autostart").checked) {
      await invoke("start_at_login_set", { on: $("autostart").checked });
    }
    unlisten();
    await openApp();
  });
}

async function begin(report, options) {
  $("checks").hidden = true;
  $("welcome-title").textContent = "Preparing your voice model";
  $("intro").textContent = "Once setup finishes, you can dictate offline.";
  const transfer = $("transfer");
  transfer.hidden = false;
  transfer.removeAttribute("value");
  feedback.textContent = "Checking existing files…";
  const folder = $("model-folder").value.trim();
  const models_dir = folder === report.models_dir ? options.models_dir : folder || null;
  const unlisten = await listen("setup-progress", ({ payload }) => {
    transfer.max = payload.total;
    transfer.value = payload.done;
    feedback.textContent = `${payload.stage} · ${gb(payload.done)} of ${gb(payload.total)}`;
  });
  action("Pause", () => invoke("pause_setup"));
  try {
    await invoke("prepare_speech", { options: { models_dir, backend: $("backend").value } });
  } catch (error) {
    $("checks").hidden = false;
    $("welcome-title").textContent = "Continue setup";
    action("Resume", () => begin(report, options));
    throw error;
  } finally {
    transfer.hidden = true;
    unlisten();
  }
  const [, , , registered] = await invoke("setup_info");
  if (!registered) return servicePrompt(false);
  action("Start dictating", practice);
  await practice();
}

async function init() {
  const info = await invoke("setup_info");
  if (!info) return openApp();
  const [report, options, microphone, registered] = info;
  if (report.desktop_session === "wayland") {
    $("welcome-title").textContent = "Sign in with X11";
    $("intro").textContent = "Voice Type needs an X11 session for the global hotkey and paste. Choose X11 at login and reopen Voice Type.";
    button.hidden = true;
    return;
  }
  if (report.status === "ready") return servicePrompt(registered);
  $("mic").textContent = microphone ? "Detected" : "Connect before dictating";
  $("engine").textContent = `Qwen3-ASR · ${report.backend === "vulkan" ? "Vulkan GPU" : "CPU"}`;
  $("space").textContent = report.free_bytes == null ? "Unknown" : gb(report.free_bytes);
  $("model-folder").value = report.models_dir;
  $("backend").value = options.backend;
  $("model-folder").oninput = () => { button.textContent = "Verify and set up · up to 2.52 GB"; };
  $("checks").hidden = false;
  feedback.textContent = report.issues.join(" ") || "Dictation runs offline. Apps on your Linux account can use the speech service and save text in History.";
  action(report.download_bytes ? `Download and set up · ${gb(report.download_bytes)}` : "Verify and set up", () => begin(report, options));
}

init().catch((error) => {
  feedback.textContent = String(error);
  feedback.className = "problem";
  action("Retry", init);
});
