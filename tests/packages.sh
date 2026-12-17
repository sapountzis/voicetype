#!/usr/bin/env bash
# Exercise both release formats and the bootstrap without contacting a publisher.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export HOME=$tmp/home
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME DISPLAY VOICETYPE_ROOT VOICETYPE_USER_CONFIG_DIR DBUS_SESSION_BUS_ADDRESS
export XDG_RUNTIME_DIR="$tmp/run"
mkdir -m700 "$XDG_RUNTIME_DIR"
arch=$(dpkg --print-architecture)
dist=$PWD/target/dist
(cd "$dist" && sha256sum --check "SHA256SUMS-$arch")
dpkg-deb -x "$dist/voicetype-$arch.deb" "$tmp/deb"
cmp LICENSE "$tmp/deb/usr/lib/voicetype/LICENSE"
tar -xOf "$dist/voicetype-linux-$arch.tar.gz" app/LICENSE | cmp LICENSE -
notices=$tmp/deb/usr/lib/voicetype/licenses/Rust.txt
grep -Fq 'https://crates.io/api/v1/crates/tauri/' "$notices"
grep -Fq 'Mozilla Public License Version 2.0' "$notices"
grep -Fq 'Copyright (c) 2017 Szymon Wieloch' "$notices"
tar -xOf "$dist/voicetype-linux-$arch.tar.gz" app/licenses/Rust.txt | cmp "$notices" -
bin=$tmp/deb/usr/bin/voicetype
test -x "$tmp/deb/usr/lib/voicetype/voicetyped"
test ! -e "$tmp/deb/usr/bin/voicetyped"
cmp api/v1/transcription.proto "$tmp/deb/usr/lib/voicetype/api/v1/transcription.proto"
cmp api/v1/fixtures.json "$tmp/deb/usr/lib/voicetype/api/v1/fixtures.json"
"$bin" setup --dry-run --json >"$tmp/plan"
test ! -e "$HOME"
python3 - "$tmp/plan" <<'PY'
import json, os, sys
with open(sys.argv[1]) as f:
    plan = json.load(f)
assert plan["status"] == "incomplete"
assert plan["desktop_session"] == "unavailable"
assert plan["download_bytes"] == 2520744608
assert plan["models_dir"] == os.path.expanduser("~/.local/share/voicetype/models")
PY
if "$bin" setup --non-interactive --json >"$tmp/error"; then exit 1; fi
grep -q -- '--yes' "$tmp/error"
mkdir -p "$tmp/fake"
cat >"$tmp/fake/curl" <<'EOF'
#!/bin/bash
echo "$*" >>"$HOME/calls"
while [ "$1" != -o ]; do shift; done
printf bad >"$2"
EOF
chmod +x "$tmp/fake/curl"
mkdir -p "$HOME"
if PATH="$tmp/fake:$PATH" "$bin" setup --non-interactive --yes --json >"$tmp/error"; then exit 1; fi
grep -q 'Checksum mismatch' "$tmp/error"
grep -q 'https://huggingface.co/' "$HOME/calls"
test -z "$(find "$HOME" -name '*.part' -o -name '*.gguf')"

./install.sh --from "$dist" --app-only
test -x "$HOME/.local/bin/voicetype"
test -x "$HOME/.local/lib/voicetype/app/voicetyped"
test ! -e "$HOME/.local/bin/voicetyped"
test ! -S "$XDG_RUNTIME_DIR/voicetype/transcription-v1.sock"
test -f "$HOME/.local/share/applications/voicetype.desktop"
portable="$tmp/portable copy"
./install.sh --from "$dist" --portable "$portable" --app-only
mkdir -p "$portable/state"
echo keep >"$portable/state/history.db"
(
  exec 7<"$portable/app"
  flock -s 7
  if ./install.sh --from "$dist" --portable "$portable" --app-only 2>"$tmp/upgrade-error"; then exit 1; fi
  grep -Fq 'Quit Voice Type' "$tmp/upgrade-error"
)
./install.sh --from "$dist" --portable "$portable" --app-only
grep -qx keep "$portable/state/history.db"
test -x "$portable/app/voicetyped"
"$portable/run.sh" sharing --json | grep -q '"registered":false'
if "$portable/run.sh" sharing setup; then exit 1; fi
"$portable/run.sh" setup --dry-run --json >"$tmp/portable"
grep -q '"mode":"portable"' "$tmp/portable"
grep -Fq "$portable/inference/models" "$tmp/portable"
echo "Package checks passed"
