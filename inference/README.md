# inference

Voice Type runs Qwen3-ASR 1.7B Q8_0 and its audio projector through llama.cpp. The desktop app chooses a free loopback port and starts the server automatically. The CLI and first-launch wizard share the pins and download logic in [provision.rs](../src/provision.rs).

## Run the server directly

From this directory in a source checkout, use the following commands for integration tests.

```sh
../setup
./serve.sh           # CPU, 127.0.0.1:8090
./serve.sh vulkan    # alternatively, use the GPU
```

`serve.sh` accepts a backend, a model directory and a cache directory, in that order. `PORT` overrides the standalone port. The source defaults are `models/` and `cache/` in this folder. Both backends live under `vendor/`. The release archives and checksums are pinned in [setup](../setup). Recheck speech output after upgrading them.

Model settings and relative paths are in [models.ini](models.ini).

## Check

```sh
curl -s 127.0.0.1:8090/v1/models   # "asr" should report "loaded"
```

`asr` loads at startup.
`/health` can answer before the speech model finishes loading, so wait on `/v1/models`. If a model process crashes,
the router reloads it on the next request for that model.

## Requests

OpenAI-compatible chat API; set `model` to `asr`.

```sh
# speech: base64 WAV, 16 kHz mono
curl -s 127.0.0.1:8090/v1/chat/completions -H 'Content-Type: application/json' -d '{
  "model": "asr", "temperature": 0,
  "messages": [{"role": "user", "content": [{"type": "input_audio",
    "input_audio": {"data": "'"$(base64 -w0 clip.wav)"'", "format": "wav"}}]}]}'
```
