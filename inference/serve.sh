#!/usr/bin/env bash
set -euo pipefail
here=$(dirname "$(readlink -f "$0")")
backend=${1:-cpu}
cd "${2:-$here/models}"
export XDG_CACHE_HOME=${3:-$here/cache}
export LLAMA_CACHE=$XDG_CACHE_HOME/llama.cpp
export MESA_SHADER_CACHE_DIR=$XDG_CACHE_HOME/mesa
exec "$here/vendor/$backend/llama-server" --models-preset "$here/models.ini" --host 127.0.0.1 --port "${PORT:-8090}"
