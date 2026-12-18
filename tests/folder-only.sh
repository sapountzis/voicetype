#!/usr/bin/env bash
# Lists every file the app writes outside voicetype/ in a few seconds under strace; silent and exit 0 when there is none.
# Usage: tests/folder-only.sh [seconds]   (uses target/debug/voicetype)
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
LOG=$ROOT/state/tmp/strace.log
mkdir -p "$ROOT/state/tmp"
VOICETYPE_BIN=$ROOT/target/debug/voicetype timeout -s INT "${1:-8}" \
  strace -f -qq -e trace=openat,creat,mkdir,mkdirat,rename,renameat2,unlink,unlinkat,symlink,link -o "$LOG" "$ROOT/run.sh" >/dev/null 2>&1
out=$(grep -E 'O_WRONLY|O_RDWR|O_CREAT|mkdir|rename|unlink|symlink|link\(' "$LOG" | grep -v ' = -1 ' |
  grep -oE '"[^"]+"' | tr -d '"' | grep '^/' | sort -u |
  grep -vE "^($ROOT|/dev/|/proc/|/sys/|/run/user/[0-9]+/(dconf|at-spi|bus|pulse|pipewire)|/tmp/\.X11-unix|/dev/shm/)" |
  grep -vE "^(${XDG_RUNTIME_DIR:-/tmp}/voicetype|/tmp/voicetype-$UID)(/[a-f0-9]{20})?(/(profile.lock|admin.sock|transcription-v2.sock|asr.sock))?$")
[ -z "$out" ] || { echo "$out"; exit 1; }
