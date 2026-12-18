#!/usr/bin/env bash
# Exercise registration transactions without connecting to a real user manager.
# tests/contract.py covers actual descriptor passing and service activation.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export HOME=$tmp/home XDG_RUNTIME_DIR=$tmp/run
unset XDG_CONFIG_HOME XDG_DATA_HOME VOICETYPE_USER_CONFIG_DIR VOICETYPE_ROOT DBUS_SESSION_BUS_ADDRESS
mkdir -m700 "$HOME" "$XDG_RUNTIME_DIR" "$tmp/bin"
cat >"$tmp/bin/systemctl" <<'STUB'
#!/usr/bin/env bash
set -eu
echo "$*" >>"$HOME/manager"
if [ -e "$HOME/offline" ]; then exit 1; fi
if [[ $* == *'enable --now'* && -f $HOME/fail ]]; then
    rm "$HOME/fail"
    exit 1
fi
STUB
chmod +x "$tmp/bin/systemctl"
export PATH="$tmp/bin:$PATH"
fixture() {
    local profile=$1
    mkdir -p "$profile/inference" "$profile/state"
    ln -s "$PWD/vendor" "$profile/vendor"
    ln -s "$PWD/inference/serve.sh" "$profile/inference/serve.sh"
    local models=$profile/inference/models/asr/ggml-org/Qwen3-ASR-1.7B-GGUF
    mkdir -p "$models"
    # No model loads in registration checks. Use disposable sparse files.
    truncate -s 2165035232 "$models/Qwen3-ASR-1.7B-Q8_0.gguf"
    truncate -s 355709376 "$models/mmproj-Qwen3-ASR-1.7B-Q8_0.gguf"
}
one=$tmp/first
two="$tmp/second copy"
fixture "$one"
fixture "$two"
first() { target/release/voicetype --portable "$one" sharing "$@"; }
second() { target/release/voicetype --portable "$two" sharing "$@"; }
reg=$HOME/.config/voicetype/local-apps.toml
units=$HOME/.config/systemd/user
# The daemon must reject an attempt to start outside socket activation.
status=0
timeout 2 target/release/voicetyped --private "$one" || status=$?
if [ "$status" != 1 ] || [ -e "$one/state/engine.lock" ]; then
    echo "Unexpected private service startup" >&2
    exit 1
fi
touch "$HOME/offline"
if first on; then exit 1; fi
test ! -e "$reg"
rm "$HOME/offline"
first on
cp "$reg" "$tmp/original"
: >"$HOME/manager"
target/release/voicetype --portable "$one" --refresh
if grep -Eq 'enable|disable|reset-failed| start ' "$HOME/manager"; then exit 1; fi
# A managed upgrade replaces the listener without changing opt-in or identity.
printf '# Managed by Voice Type\n[Socket]\nListenStream=%%t/voicetype/old.sock\n' >"$units/voicetype.socket"
target/release/voicetype --portable "$one" --refresh
grep -Fxq 'ListenStream=%t/voicetype/transcription-v2.sock' "$units/voicetype.socket"
grep -q 'try-restart voicetype.socket' "$HOME/manager"
cmp "$reg" "$tmp/original"
first on
grep -q 'reset-failed voicetype.socket voicetype.service' "$HOME/manager"
cmp "$reg" "$tmp/original"
if second on; then exit 1; fi
second off
cmp "$reg" "$tmp/original"
touch "$HOME/fail"
if second switch; then exit 1; fi
cmp "$reg" "$tmp/original"
second switch
if cmp -s "$reg" "$tmp/original"; then exit 1; fi
grep -Fq "$two" "$units/voicetype.service"
grep -Fxq 'SocketMode=0600' "$units/voicetype.socket"
grep -Fxq 'DirectoryMode=0700' "$units/voicetype.socket"
if command -v systemd-analyze >/dev/null; then
    systemd-analyze verify "$units/voicetype.service" "$units/voicetype.socket"
fi
first off
test -e "$reg"
second off
test ! -e "$reg"
test -e "$two/state/private"
target/release/voicetype --portable "$two" --refresh
test ! -e "$reg"
test ! -e "$units/voicetype.socket"
test ! -e "$units/voicetype.service"
echo unrelated >"$units/voicetype.service"
if first on; then exit 1; fi
grep -Fxq unrelated "$units/voicetype.service"
echo "Registration, switching, rollback and ownership checks passed"
