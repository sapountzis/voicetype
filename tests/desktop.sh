#!/usr/bin/env bash
# End to end on a private X display (Xvfb) and D-Bus session; jfk.wav is the microphone through a private ALSA config,
# the speaker a recorded null sink on a private PipeWire. Nothing reaches your desktop, clipboard or audio.
# Only the executable, runtime and model files are shared with the checkout.
# Usage: tests/desktop.sh [--welcome|--offline]   (needs Xvfb, metacity, xdotool, xwininfo, xed, gnome-terminal, sox, import,
#                            pipewire, wireplumber, pw-record, dbus-run-session, python3-xlib, xclip;
#                            uses target/release/voicetype and inference/)
set -uo pipefail
SOURCE=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${DESKTOP_TEST_INNER:-}" ]; then
  export ROOT=$(mktemp -d "$SOURCE/target/desktop-XXXXXXXX")
  export D=$ROOT/fixture
  export HOME=$ROOT/home
  export WELCOME=${1:-}
  export XDG_RUNTIME_DIR=$(mktemp -d /tmp/vt-desktop-XXXXXXXX)
  trap 'rm -rf "$XDG_RUNTIME_DIR"' EXIT
  mkdir -p "$D" "$HOME" "$ROOT/target" "$ROOT/inference" "$ROOT/state"
  # Exercise recovery of a stopped socket and first-run consent separately.
  mkdir -p "$D/xdg/config/voicetype"
  if [ "$WELCOME" != --welcome ]; then
    cat >"$D/xdg/config/voicetype/local-apps.toml" <<EOF
executable = "$SOURCE/target/release/voicetyped"
portable = "$ROOT"
data = "$ROOT/state"
id = "1270e8a4-60eb-4fac-ae6e-cd11220c5fb1"
EOF
  fi
  cp "$SOURCE/run.sh" "$ROOT/"
  ln -s "$SOURCE/target/release" "$ROOT/target/release"
  ln -s "$SOURCE"/{vendor,tests} "$ROOT/"
  ln -s "$SOURCE"/inference/{vendor,serve.sh} "$ROOT/inference/"
  if [ "$WELCOME" != --welcome ]; then ln -s "$SOURCE/inference/models" "$ROOT/inference/"; fi
  echo "Disposable desktop profile: $ROOT"
  sox "$ROOT/tests/fixtures/jfk.wav" -t raw -e floating-point -b 32 "$D/mic.raw" pad 1 60
  cat >"$D/asound.conf" <<EOF
pcm.!default { type asym; capture.pcm "mic"; playback.pcm "speaker" }
pcm.mic { type plug; slave { pcm "micfile"; format FLOAT_LE; rate 16000; channels 1 } }
pcm.micfile { type file; slave.pcm "nul"; file "/dev/null"; infile "$D/mic.raw"; format "raw" }
pcm.speaker { type pipewire }
pcm.nul { type null }
EOF
  mkdir -p "$D/xdg/config/gtk-3.0"   # the editor and terminal stay silent, so only the app is recorded
  printf '[Settings]\ngtk-enable-event-sounds=0\ngtk-error-bell=0\n' >"$D/xdg/config/gtk-3.0/settings.ini"
  mkdir -p "$D/xdg/config/pipewire/pipewire-pulse.conf.d" "$D/pulse"
  echo "pulse.properties = { server.address = [ \"unix:$D/pulse/native\" ] }" \
    >"$D/xdg/config/pipewire/pipewire-pulse.conf.d/address.conf"
  mkdir -p "$D/xdg/config/pipewire/pipewire.conf.d" "$D/xdg/config/wireplumber/main.lua.d" "$D/xdg/config/wireplumber/bluetooth.lua.d"
  cat >"$D/xdg/config/pipewire/pipewire.conf.d/speaker.conf" <<'CONF'
context.objects = [
  { factory = adapter args = { factory.name = support.null-audio-sink node.name = speaker media.class = Audio/Sink
      audio.position = [ MONO ] node.driver = true priority.driver = 2000 priority.session = 2000 object.linger = true } }
]
CONF
  printf 'alsa_monitor.enabled = false\nv4l2_monitor.enabled = false\nlibcamera_monitor.enabled = false\n' \
    >"$D/xdg/config/wireplumber/main.lua.d/51-no-devices.lua"
  echo 'bluez_monitor.enabled = false' >"$D/xdg/config/wireplumber/bluetooth.lua.d/51-no-devices.lua"
  DESKTOP_TEST_INNER=1 timeout 240 dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24 -nolisten tcp" "$0" 2>"$D/session.log"
  exit $?
fi

export XDG_CONFIG_HOME=$D/xdg/config XDG_DATA_HOME=$D/xdg/data XDG_CACHE_HOME=$D/xdg/cache XDG_STATE_HOME=$D/xdg/state
export XDG_SESSION_TYPE=x11 GSETTINGS_BACKEND=memory
export PIPEWIRE_RUNTIME_DIR=$D/pipewire PULSE_SERVER=unix:$D/pulse/native   # the private audio server only
mkdir -p "$PIPEWIRE_RUNTIME_DIR"
LOG=$ROOT/state/logs/desktop
failed=0
shot() { import -window root "$D/$1.png"; }
check() { if new | grep -qE "$2"; then echo "ok    $1"; else echo "FAIL  $1"; failed=1; fi; }
wait_for() {
  for _ in $(seq 1 "${2:-60}"); do
    new | grep -qE "$1" && return 0
    sleep 0.5
  done
  echo "Timed out waiting for $1" >&2
  return 1
}
count() { new | grep -cE "$1"; }
new() { grep -hE " run=[0-9]+-$APP_PID " "$LOG"/voicetype.*.log 2>/dev/null; }
esc_free() { python3 -I -c '   # whether another app can grab Esc, which fails while someone holds it
from Xlib import X, XK, display
d = display.Display(); root = d.screen().root; caught = []
code = d.keysym_to_keycode(XK.string_to_keysym("Escape"))
root.grab_key(code, 0, False, X.GrabModeAsync, X.GrabModeAsync, onerror=lambda *a: caught.append(1)); d.sync()
raise SystemExit(1 if caught else 0)'; }

# Simulate the manager only. Pass a real inherited fd to the release daemon.
mkdir "$D/bin"
export PATH="$D/bin:$PATH"
cat >"$D/bin/systemctl" <<'STUB'
#!/usr/bin/env bash
set -eu
echo "$*" >>"$D/manager"
if [ "$WELCOME" = --offline ]; then exit 1; fi
case "$*" in
  *" show "*) printf 'UnitFileState=enabled\nActiveState=inactive\n' ;;
  *" start voicetype.socket"|*" enable --now voicetype.socket")
    sock=$XDG_RUNTIME_DIR/voicetype/transcription-v1.sock
    rm -f "$sock"
    systemd-socket-activate -E HOME -E XDG_RUNTIME_DIR -E XDG_CONFIG_HOME -l "$sock" \
      "$ROOT/target/release/voicetyped" --activated "$ROOT" </dev/null >>"$D/service.log" 2>&1 &
    echo $! >"$D/service.pid"
    for _ in {1..100}; do [ -S "$sock" ] && break; sleep .02; done
    chmod 600 "$sock" ;;
esac
STUB
chmod +x "$D/bin/systemctl"
trap 'if [ -f "$D/service.pid" ]; then kill "$(cat "$D/service.pid")" 2>/dev/null || true; fi; pkill -P $$ || true' EXIT
pipewire >"$D/pipewire.log" 2>&1 &
sleep 1
wireplumber >"$D/wireplumber.log" 2>&1 &
pipewire -c pipewire-pulse.conf >"$D/pipewire-pulse.log" 2>&1 &
sleep 2
pw-record --target speaker --rate 16000 --channels 1 --format s16 "$D/speaker.wav" & RECORDER=$!
metacity --replace --no-composite >/dev/null 2>&1 &
touch "$D/target.txt"
xed "$D/target.txt" >/dev/null 2>&1 &
sleep 3
rm -f "$ROOT/state/settings.toml"   # the default hotkey
if [ "$WELCOME" != --welcome ]; then
  "$ROOT/run.sh" sharing --json | grep -q '"registered":true' || exit 1
fi
ALSA_CONFIG_PATH=$D/asound.conf "$ROOT/run.sh" >"$D/app.log" 2>&1 & APP_PID=$!
if [ "$WELCOME" = --offline ]; then
  wait_for 'event="setup.checked"' || exit 1
  grep -q ' show voicetype.socket' "$D/manager" || exit 1
  if new | grep -q 'event="desktop.initialized"' || [ -e "$ROOT/state/engine.lock" ] || [ -e "$D/service.pid" ]; then
    echo "FAIL  desktop claimed a speech service without a user manager"
    exit 1
  fi
  echo "ok    unavailable manager leaves dictation off"
  exit 0
fi
if [ "$WELCOME" = --welcome ]; then
  wait_for 'event="setup.checked"' || exit 1
  timeout 10 xdotool search --onlyvisible --sync --name '^voicetype$' windowactivate --sync || exit 1
  ln -s "$SOURCE/inference/models" "$ROOT/inference/"
  sleep 1
  shot welcome
  xdotool key Tab Tab Return
  wait_for 'event="setup.completed"' || exit 1
  sleep 1
  [ ! -e "$D/service.pid" ] || exit 1
  xdotool key Return
  wait_for 'event="desktop.initialized"' || exit 1
  sleep 1
  xdotool key ctrl+space; sleep 2; xdotool key ctrl+space
  wait_for 'event="paste.completed"' 120 || exit 1
  printf sentinel | xclip -selection clipboard
  xdotool key ctrl+a ctrl+c
  sleep .5
  shot practice
  xclip -selection clipboard -o | grep -qi 'fellow Americans' || exit 1
  xdotool key Tab space Tab Return
  wait_for 'event="settings.saved" setting="autostart"' || exit 1
  grep -Fq "$ROOT/run.sh" "$HOME/.config/autostart/voicetype.desktop" || exit 1
  wait_for 'event="ui.ready" window="main"' || exit 1
  echo "ok    first run, practice paste and start at login"
  service_pid=$(cat "$D/service.pid")
  kill -TERM "$APP_PID" "$service_pid"
  exit 0
fi
wait_for 'event="desktop.initialized"' || { cat "$D/app.log"; exit 1; }
[ "$(grep -c ' start voicetype.socket' "$D/manager")" = 1 ] || exit 1
check "desktop ready before model load" 'event="desktop.initialized"'
wait_for 'event="ui.ready" window="main"' || exit 1
if flock -n "$ROOT/target/release" true; then echo "FAIL  running desktop permits upgrade"; exit 1; fi
echo "ok    running desktop prevents upgrade"
if pgrep -P "$(cat "$D/service.pid")" -x llama-server; then
  echo "FAIL  loaded a model without audio"; failed=1
fi

timeout 10 xdotool search --onlyvisible --sync --class xed windowactivate --sync; sleep 0.5
xdotool key ctrl+space; sleep 2; shot 1-recording
size=$(xwininfo -name "voicetype indicator" | awk '/Width:/{w=$2} /Height:/{h=$2} END{print w "x" h}')
if [ "$size" = 400x64 ]; then echo "ok    pill window is 400x64"; else echo "FAIL  pill window is $size"; failed=1; fi
xdotool keydown ctrl+space; sleep 0.3; xdotool keyup ctrl+space
wait_for 'event="paste.completed"' || exit 1
check "indicator reporting" 'event="ui.ready" window="indicator"'
check "main reporting" 'event="ui.ready" window="main"'
check "transcription correlated" 'session=1}.*event="transcription.completed"'
sleep 1; shot 2-editor
check "editor paste with Ctrl+V" 'session=1}.*event="paste.completed" shortcut=CtrlV '
xdotool key ctrl+s; sleep 1
if grep -qi 'fellow Americans' "$D/target.txt"; then echo "ok    editor received speech"; else echo "FAIL  editor text"; failed=1; fi
if esc_free; then echo "ok    Esc is free after a dictation"; else echo "FAIL  Esc is free after a dictation"; failed=1; fi

# Both cues must play even when the indicator can't process phase events.
mapfile -t views < <(pgrep -P "$APP_PID" -f WebKitWebProcess)
kill -STOP "${views[@]}" || failed=1
xdotool key ctrl+space; sleep 1
before_cancel=$(stat -c %s "$D/speaker.wav")
xdotool key Escape; sleep 1
before_resume=$(stat -c %s "$D/speaker.wav")
kill -CONT "${views[@]}" || failed=1
check "Esc cancels" 'before=Recording command="Cancel" after=Idle'

/usr/libexec/gnome-terminal-server --app-id local.voicetype.test >/dev/null 2>&1 &
sleep 2
gnome-terminal --app-id local.voicetype.test -- tee "$D/terminal.txt" >/dev/null 2>&1 &
timeout 10 xdotool search --onlyvisible --sync --class gnome-terminal windowactivate --sync; sleep 0.5
xdotool key ctrl+space; sleep 2; xdotool key ctrl+space
wait_for 'event="paste.completed" shortcut=CtrlShiftV' || exit 1
sleep 1; shot 3-terminal
check "terminal paste with Ctrl+Shift+V" 'session=3}.*event="paste.completed" shortcut=CtrlShiftV '
xdotool key Return; sleep 0.5
if grep -qi 'fellow Americans' "$D/terminal.txt"; then echo "ok    terminal received speech"; else echo "FAIL  terminal text"; failed=1; fi
if new | grep -qiE 'fellow Americans|class=|Gnome-terminal|Xed|/home/|/tmp/'; then echo "FAIL  private data in log"; failed=1; else echo "ok    private data absent from log"; fi

# a second launch opens the running app's window
"$ROOT/run.sh" >/dev/null 2>&1; sleep 2; shot 4-history
if [ "$(count 'event="app.reactivated"')" -eq 1 ] && [ "$(pgrep -P $$ -cx voicetype)" -eq 1 ]; then echo "ok    single instance"; else echo "FAIL  single instance"; failed=1; fi

# Settings: capture the current hotkey, then Ctrl+Alt+K, then use it
W=$(xdotool search --name '^voicetype$' | tail -1)
MID=$(( $(xdotool getwindowgeometry --shell "$W" | awk -F= '/^WIDTH=/{print $2}') / 2 ))
if [ -x "$SOURCE/target/grpc-env/bin/python" ]; then
  # An external completion cannot steal the selected transcript, clipboard
  # or Retry. Distinguish it by using only the second half of the fixture.
  printf sentinel | xclip -selection clipboard
  before=$(sha256sum "$ROOT/state/last.wav")
  "$SOURCE/target/grpc-env/bin/python" -B "$SOURCE/tests/other_app.py" || failed=1
  if [ "$(xclip -selection clipboard -o)" = sentinel ] && [ "$(sha256sum "$ROOT/state/last.wav")" = "$before" ]; then
    echo "ok    another app leaves clipboard and Retry alone"
  else echo "FAIL  external side effect"; failed=1; fi
  xdotool windowactivate --sync "$W" key ctrl+c
  for _ in {1..50}; do
    if xclip -selection clipboard -o | grep -qi 'fellow Americans'; then break; fi
    sleep .1
  done
  if xclip -selection clipboard -o | grep -qi 'fellow Americans'; then
    echo "ok    desktop selection survives external arrival"
  else echo "FAIL  selection changed"; failed=1; fi
  shot 4-other-app
fi

# Terminate only the test service. Retry must reconnect and copy without paste.
service_pid=$(cat "$D/service.pid")
kill -TERM "$service_pid" || exit 1
for _ in {1..80}; do [ ! -e "/proc/$service_pid/exe" ] && break; sleep .1; done
printf sentinel | xclip -selection clipboard
xdotool mousemove --window "$W" $((2 * MID - 72)) 32 click 1
wait_for 'outcome="copied"' 120 || exit 1
if xclip -selection clipboard -o | grep -qi 'fellow Americans' && [ "$(count 'event="paste.completed"')" -eq 2 ]; then
  echo "ok    Retry desktop reconnects and copies without paste"
else echo "FAIL  Retry desktop"; failed=1; fi
xdotool windowactivate --sync "$W" mousemove --window "$W" $((MID + 47)) 32 click 1; sleep 0.5   # Settings tab
toggles=$(count 'command="Toggle"')
xdotool mousemove --window "$W" "$MID" 130 click 1; sleep 0.5                                    # hotkey field
xdotool key ctrl+space; sleep 1
if grep -q 'hotkey = "Ctrl+Space"' "$ROOT/state/settings.toml" && [ "$(count 'command="Toggle"')" -eq "$toggles" ]; then
  echo "ok    current hotkey captured in Settings"; else echo "FAIL  current hotkey captured in Settings"; failed=1; fi
xdotool mousemove --window "$W" "$MID" 130 click 1; sleep 0.5
xdotool key ctrl+alt+k; sleep 1
for _ in {1..50}; do
  xdotool search --onlyvisible --name '^voicetype indicator$' >/dev/null || break
  sleep .1
done
shot 5-settings
if grep -q 'hotkey = "Ctrl+Alt+K"' "$ROOT/state/settings.toml"; then echo "ok    hotkey saved"; else echo "FAIL  hotkey saved"; failed=1; fi
xdotool key Escape; sleep 0.5                        # hides the main window
toggles=$(count 'command="Toggle"')
xdotool key ctrl+space; sleep 1
if [ "$(count 'command="Toggle"')" -eq "$toggles" ]; then echo "ok    old hotkey released"; else echo "FAIL  old hotkey released"; failed=1; fi
xdotool key ctrl+alt+k; sleep 1; xdotool key Escape; sleep 1
if [ "$(count 'command="Toggle"')" -gt "$toggles" ]; then echo "ok    new hotkey works"; else echo "FAIL  new hotkey works"; failed=1; fi

SERVER_PID=$(cat "$D/service.pid")
kill -TERM "$APP_PID"; wait "$APP_PID" || true
if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
  echo "ok    desktop exit leaves the service independent"
  kill -TERM "$SERVER_PID"
else echo "FAIL  independent service missing"; failed=1; fi
kill $RECORDER; wait $RECORDER
# Only live desktop captures play cues. Neither another client nor Retry plays one.
if python3 -I - "$D/speaker.wav" "$before_cancel" "$before_resume" <<'PY'; then echo "ok    start and stop sounds"; else echo "FAIL  start and stop sounds"; failed=1; fi
import array, math, sys, wave
w = wave.open(sys.argv[1]); a = array.array("h"); a.frombytes(w.readframes(w.getnframes()))
def power(x, f):  # Goertzel at 16 kHz
    k = 2 * math.cos(2 * math.pi * f / 16000); s1 = s2 = 0.0
    for v in x: s1, s2 = v + k * s1 - s2, s1
    return s1 * s1 + s2 * s2 - k * s1 * s2
B = 160  # 10 ms
loud = [i for i in range(0, len(a) - B, B) if max(map(abs, a[i:i + B])) > 300]
events, run = [], []
for i in loud:
    if run and i - run[-1] > 20 * B: events.append(run); run = []
    run.append(i)
if run: events.append(run)
shapes = []
for e in events:
    head, tail = a[e[0]:e[0] + 800], a[e[-1] + B - 800:e[-1] + B]  # first and last 50 ms
    up = power(head, 660) > power(head, 880) and power(tail, 880) > power(tail, 660)
    down = power(head, 880) > power(head, 660) and power(tail, 660) > power(tail, 880)
    shapes.append("up" if up else "down" if down else "?")
print("      sounds heard:", " ".join(shapes))
if shapes != ["up", "down"] * 4: sys.exit(1)
before_cancel, before_resume = (int(size) // w.getsampwidth() for size in sys.argv[2:])
sys.exit(0 if events[2][-1] < before_cancel < events[3][-1] < before_resume else 1)
PY

exit $failed
