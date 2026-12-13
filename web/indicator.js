const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const pill = $("pill"), dot = $("dot"), paused = $("paused"), text = $("text"), wave = $("wave");
document.fonts.load("13px Commissioner"); // so the first message is measured in the right font

const RUN_WIDTH = "200px"; // the capsule while recording, paused and transcribing
const PAUSE_MS = 600, DONE_MS = 400, MESSAGE_MS = 3000, FADE_MS = 200;
const DOTS = { Info: "", Warn: "amber", Error: "red" };

let phase = null;
let noticeTimer = null; // set while a notice is showing
let visible = false;
let hideTimer = null;

function appear() {
  clearTimeout(hideTimer);
  if (visible) return;
  visible = true;
  pill.classList.remove("hidden", "cancelled");
  pill.classList.add("appear");
}

function disappear(cancelled) {
  if (!visible) return;
  visible = false;
  pill.classList.remove("appear");
  pill.classList.add(cancelled ? "cancelled" : "hidden");
  hideTimer = setTimeout(() => {
    pill.classList.remove("cancelled");
    pill.classList.add("hidden");
    invoke("hide_pill");
  }, FADE_MS);
}

function look(state, dotClass) {
  pill.dataset.state = state;
  pill.classList.toggle("message", state === "message");
  dot.className = "dot " + dotClass;
  if (state !== "message") pill.style.width = RUN_WIDTH;
  drawn = null;
}

function showPhase(cancelled) {
  if (phase === "Recording") {
    look("recording", "red");
    lastSpeech = performance.now();
    appear();
  } else if (phase === "Transcribing") {
    look("transcribing", "");
    appear();
  } else {
    disappear(cancelled);
  }
}

function onPhase(p) {
  const prev = phase;
  phase = p;
  if (prev !== null) {
    if (p === "Recording" && prev !== "Recording") sound(true);
    if (prev === "Recording" && p !== "Recording") sound(false);
  }
  if (noticeTimer) return; // the notice finishes first
  const running = (x) => x === "Recording" || x === "Transcribing";
  if (running(p) && running(prev) && p === prev) return;
  showPhase(running(prev) && !running(p));
}

function onNotice(n) {
  clearTimeout(noticeTimer);
  if (n.kind === "Done") {
    look("done", "");
    noticeTimer = setTimeout(endNotice, DONE_MS);
  } else {
    look("message", DOTS[n.kind]);
    text.textContent = n.text;
    // capsule grows to fit: padding 14 + dot 8 + gap 10 + text + padding 16 + border 2, and 1 for sub-pixel text widths
    pill.style.width = Math.min(360, 51 + text.scrollWidth) + "px";
    noticeTimer = setTimeout(endNotice, MESSAGE_MS);
  }
  appear();
}

function endNotice() {
  noticeTimer = null;
  showPhase(false);
}

// Bars mirrored around the centre: each new level enters at the centre and travels outward.

let level = 0, speaking = false, lastSpeech = 0;
const BAR = 2, PITCH = 3.5, STEP_MS = 45; // bar width and spacing in px; one bar outward every 45 ms
const trail = new Float32Array(32); // past levels, [0] the newest
let live = 0, stepped = 0, lastFrame = 0, drawn = null;
const still = matchMedia("(prefers-reduced-motion: reduce)");
const ctx = wave.getContext("2d");
const css = getComputedStyle(document.documentElement);
const TXT = css.getPropertyValue("--txt").trim(), ACCENT = css.getPropertyValue("--accent").trim();

function onVoice(v) {
  level = v.level;
  speaking = v.speaking;
  if (speaking) lastSpeech = performance.now();
}

function frame(now) {
  requestAnimationFrame(frame);
  const state = pill.dataset.state;
  const dt = Math.min(100, now - lastFrame);
  lastFrame = now;
  if (!visible || state === "message") return;
  let mode = state;
  if (state === "recording") {
    const isPaused = !speaking && now - lastSpeech > PAUSE_MS;
    dot.className = "dot " + (isPaused ? "ring" : "red");
    paused.classList.toggle("on", isPaused);
    // square-root curve so normal speech fills about two thirds of the height; attack 50 ms, release 200 ms
    const loud = isPaused ? 0 : Math.min(1, Math.sqrt(level) * 3);
    live += (loud - live) * Math.min(1, dt / (loud > live ? 50 : 200));
    for (stepped += dt; stepped >= STEP_MS; stepped -= STEP_MS) {
      trail.copyWithin(1, 0);
      trail[0] = live;
    }
    if (isPaused) mode = "paused";
  } else {
    live = 0;
    trail.fill(0);
  }
  // the done state never changes, and with reduced motion neither does paused: draw those once
  const fixed = mode === "done" || (mode === "paused" && still.matches);
  if (fixed && drawn === mode) return;
  drawn = mode;
  draw(now, mode);
}
requestAnimationFrame(frame);

function draw(now, mode) {
  const ratio = devicePixelRatio, w = wave.clientWidth, h = wave.clientHeight;
  if (wave.width !== Math.round(w * ratio)) wave.width = Math.round(w * ratio);
  if (wave.height !== Math.round(h * ratio)) wave.height = Math.round(h * ratio);
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const half = Math.floor((w - BAR) / PITCH / 2), x0 = w / 2 - BAR / 2;
  const fill = ctx.createLinearGradient(0, 0, w, 0); // accent at the centre, warm white outward
  fill.addColorStop(0, TXT);
  fill.addColorStop(0.5, ACCENT);
  fill.addColorStop(1, TXT);
  ctx.fillStyle = fill;
  const sweep = ((now / 1200) % 1) * 1.6 - 0.3; // transcribing: a light that crosses left to right in 1.2 s
  for (let k = -half; k <= half; k++) {
    const d = Math.abs(k) / (half + 1); // 0 at the centre, 1 at the edge
    const edge = Math.cos(d * Math.PI / 2); // soft fade toward both ends
    let size = 2.5, alpha = 0.35;
    if (mode === "recording" || mode === "paused") {
      const at = Math.abs(k) - stepped / STEP_MS; // between two trail samples, so the wave glides
      const i = Math.max(0, Math.floor(at)), f = Math.max(0, at - i);
      const v = at < 0 ? live : trail[i] * (1 - f) + trail[i + 1] * f;
      const shimmer = still.matches ? 0 : 0.5 + 0.5 * Math.sin(now / 520 - d * 7); // calm ripple while quiet
      const wobble = 0.85 + 0.15 * Math.sin(now / 90 + k * 1.7);
      size = Math.max(2.5 + 1.5 * shimmer * edge, 2.5 + (h - 2.5) * v * edge * wobble);
      alpha = mode === "paused" ? 0.3 + 0.2 * shimmer : 0.45 + 0.55 * Math.min(1, v * 2 + 0.3);
    } else if (mode === "transcribing") {
      const x = (k + half) / (2 * half);
      const glow = still.matches ? 0.5 + 0.5 * Math.sin(now / 400) : Math.exp(-(((x - sweep) / 0.14) ** 2));
      size = still.matches ? 2.5 : 2.5 + 5 * glow;
      alpha = 0.25 + 0.75 * glow;
    }
    ctx.globalAlpha = alpha * (0.25 + 0.75 * edge);
    ctx.beginPath();
    ctx.roundRect(x0 + k * PITCH, (h - size) / 2, BAR, size, BAR / 2);
    ctx.fill();
  }
}

let audio = null;
function sound(up) {
  audio ??= new AudioContext();
  const notes = up ? [660, 880] : [880, 660];
  notes.forEach((f, i) => {
    const t = audio.currentTime + i * 0.06;
    const osc = audio.createOscillator(), gain = audio.createGain();
    osc.type = "sine";
    osc.frequency.value = f;
    gain.gain.setValueAtTime(0, t);
    gain.gain.linearRampToValueAtTime(0.12, t + 0.01);
    gain.gain.exponentialRampToValueAtTime(0.0001, t + 0.09);
    osc.connect(gain).connect(audio.destination);
    osc.start(t);
    osc.stop(t + 0.1);
  });
}

$("x").addEventListener("mousedown", (e) => e.preventDefault());
$("x").addEventListener("click", () => invoke("cancel"));

listen("phase", (e) => onPhase(e.payload));
listen("notice", (e) => onNotice(e.payload));
listen("voice", (e) => onVoice(e.payload));
invoke("get_phase").then((p) => {
  if (phase === null) phase = p;
});
