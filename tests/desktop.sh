#!/usr/bin/env bash
# End to end on a private X display (:77) and D-Bus session; jfk.wav is the microphone through a private ALSA config,
# the speaker a recorded null sink on a private PipeWire. Nothing reaches your desktop, clipboard or audio.
# Screenshots go to state/tmp/desktop/. settings.toml, last.wav and History are restored afterwards.
# Usage: tests/desktop.sh   (needs Xvfb, metacity, xdotool, xwininfo, xed, gnome-terminal, sox, import,
#                            pipewire, wireplumber, pw-record, dbus-run-session, python3;
#                            uses target/release/voicetype and inference/)
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
D=$ROOT/state/tmp/desktop
if [ -z "${DESKTOP_TEST_INNER:-}" ]; then
  rm -rf "$D"; mkdir -p "$D"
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
  for f in settings.toml last.wav; do [ -f "$ROOT/state/$f" ] && cp "$ROOT/state/$f" "$D/$f.saved"; done
  last=$(python3 -I -c "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute('select coalesce(max(id),0) from dictation').fetchone()[0])" "$ROOT/state/history.db" 2>/dev/null || echo 0)
  DESKTOP_TEST_INNER=1 timeout 240 dbus-run-session -- "$0" 2>"$D/session.log"; status=$?
  for f in settings.toml last.wav; do rm -f "$ROOT/state/$f"; [ -f "$D/$f.saved" ] && mv "$D/$f.saved" "$ROOT/state/$f"; done
  python3 -I -c "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute('delete from dictation where id > ?', (int(sys.argv[2]),)); c.commit()" "$ROOT/state/history.db" "$last"
  exit $status
fi

export DISPLAY=:77 XDG_CONFIG_HOME=$D/xdg/config XDG_DATA_HOME=$D/xdg/data XDG_CACHE_HOME=$D/xdg/cache XDG_STATE_HOME=$D/xdg/state
export GSETTINGS_BACKEND=memory   # no terminal bell, no writes to your dconf
export PIPEWIRE_RUNTIME_DIR=$D/pipewire PULSE_SERVER=unix:$D/pulse/native   # the private audio server only
mkdir -p "$PIPEWIRE_RUNTIME_DIR"
LOG=$ROOT/state/logs/desktop
failed=0
shot() { import -window root "$D/$1.png"; }
check() { if new | grep -qE "$2"; then echo "ok    $1"; else echo "FAIL  $1"; failed=1; fi; }
wait_for() { for _ in $(seq 1 "${2:-60}"); do new | grep -qE "$1" && return; sleep 0.5; done; }
count() { new | grep -cE "$1"; }
new() { grep -hE " run=[0-9]+-$APP_PID " "$LOG"/voicetype.*.log 2>/dev/null; }
esc_free() { python3 -I -c '   # whether another app can grab Esc, which fails while someone holds it
from Xlib import X, XK, display
d = display.Display(); root = d.screen().root; caught = []
code = d.keysym_to_keycode(XK.string_to_keysym("Escape"))
root.grab_key(code, 0, False, X.GrabModeAsync, X.GrabModeAsync, onerror=lambda *a: caught.append(1)); d.sync()
raise SystemExit(1 if caught else 0)'; }

Xvfb :77 -screen 0 1280x800x24 -nolisten tcp >/dev/null 2>&1 & XVFB=$!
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
ALSA_CONFIG_PATH=$D/asound.conf "$ROOT/run.sh" >/dev/null 2>&1 & APP_PID=$!
wait_for 'after=Idle' 170
check "server ready" 'command="ServerReady" after=Idle'

xdotool search --onlyvisible --sync --class xed windowactivate --sync; sleep 0.5
xdotool key ctrl+space; sleep 2; shot 1-recording
size=$(xwininfo -name "voicetype indicator" | awk '/Width:/{w=$2} /Height:/{h=$2} END{print w "x" h}')
if [ "$size" = 400x64 ]; then echo "ok    pill window is 400x64"; else echo "FAIL  pill window is $size"; failed=1; fi
xdotool keydown ctrl+space; sleep 0.3; xdotool keyup ctrl+space
wait_for 'event="paste.completed"'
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
wait_for 'event="paste.completed" shortcut=CtrlShiftV'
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
MID=$(( $(xdotool getwindowgeometry --shell "$W" | sed -n 's/^WIDTH=//p') / 2 ))   # tabs and settings are centred
xdotool windowactivate --sync "$W" mousemove --window "$W" $((MID + 47)) 32 click 1; sleep 0.5   # Settings tab
toggles=$(count 'command="Toggle"')
xdotool mousemove --window "$W" "$MID" 130 click 1; sleep 0.5                                    # hotkey field
xdotool key ctrl+space; sleep 1
if grep -q 'hotkey = "Ctrl+Space"' "$ROOT/state/settings.toml" && [ "$(count 'command="Toggle"')" -eq "$toggles" ]; then
  echo "ok    current hotkey captured in Settings"; else echo "FAIL  current hotkey captured in Settings"; failed=1; fi
xdotool mousemove --window "$W" "$MID" 130 click 1; sleep 0.5
xdotool key ctrl+alt+k; sleep 1; shot 5-settings
if grep -q 'hotkey = "Ctrl+Alt+K"' "$ROOT/state/settings.toml"; then echo "ok    hotkey saved"; else echo "FAIL  hotkey saved"; failed=1; fi
xdotool key Escape; sleep 0.5                        # hides the main window
toggles=$(count 'command="Toggle"')
xdotool key ctrl+space; sleep 1
if [ "$(count 'command="Toggle"')" -eq "$toggles" ]; then echo "ok    old hotkey released"; else echo "FAIL  old hotkey released"; failed=1; fi
xdotool key ctrl+alt+k; sleep 1; xdotool key Escape; sleep 1
if [ "$(count 'command="Toggle"')" -gt "$toggles" ]; then echo "ok    new hotkey works"; else echo "FAIL  new hotkey works"; failed=1; fi

SERVER_PID=$(pgrep -P "$APP_PID" -x llama-server)
kill -TERM "$APP_PID"; sleep 6
if [ -n "$SERVER_PID" ] && ! kill -0 "$APP_PID" 2>/dev/null && ! kill -0 "$SERVER_PID" 2>/dev/null; then echo "ok    quit stops the server"; else echo "FAIL  quit stops the server"; failed=1; fi
kill $RECORDER; wait $RECORDER
# four dictations: each start sound rises (660 then 880 Hz) and each stop sound falls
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
pkill -P $$; kill $XVFB
exit $failed
