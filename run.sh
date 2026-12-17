#!/usr/bin/env bash
# Starts voicetype with every config, data, cache, state and temp path pointed into state/.
# VOICETYPE_BIN overrides the binary, for example target/debug/voicetype during development.
set -euo pipefail
ROOT=$(dirname "$(readlink -f "$0")")
export VOICETYPE_ROOT=$ROOT
export VOICETYPE_USER_CONFIG_DIR=${XDG_CONFIG_HOME:-$HOME/.config}
export XDG_CONFIG_HOME=$ROOT/state/xdg/config
export XDG_DATA_HOME=$ROOT/state/xdg/data
export XDG_CACHE_HOME=$ROOT/state/xdg/cache
export XDG_STATE_HOME=$ROOT/state/xdg/state
export TMPDIR=$ROOT/state/tmp
export MESA_SHADER_CACHE_DIR=$ROOT/state/xdg/cache/mesa
if [ "$#" = 0 ]; then
  mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME" "$TMPDIR"
fi
bin=$ROOT/target/release/voicetype
if [ -x "$ROOT/app/voicetype" ]; then bin=$ROOT/app/voicetype; fi
exec "${VOICETYPE_BIN:-$bin}" "$@"
