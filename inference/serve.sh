#!/usr/bin/env bash
# A single worker. Router mode would start additional, network-accessible workers.
set -euo pipefail
umask 077
here=$(dirname "$(readlink -f "$0")")
backend=${1:?expected backend}
case $backend in cpu|vulkan) ;; *) exit 2 ;; esac
cd "${2:?expected model directory}"
export XDG_CACHE_HOME=${3:?expected cache directory}
socket=${4:?expected private Unix socket}
[[ $socket == /*.sock ]] || exit 2
export LLAMA_CACHE=$XDG_CACHE_HOME/llama.cpp
export MESA_SHADER_CACHE_DIR=$XDG_CACHE_HOME/mesa
model=asr/ggml-org/Qwen3-ASR-1.7B-GGUF
exec "$here/vendor/$backend/llama-server" --host "$socket" --alias asr \
    --model "$model/Qwen3-ASR-1.7B-Q8_0.gguf" --mmproj "$model/mmproj-Qwen3-ASR-1.7B-Q8_0.gguf" \
    --n-gpu-layers 99 --ctx-size 4096 --cache-ram 0 --parallel 1
