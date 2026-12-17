# Inference

Voice Type runs Qwen3-ASR 1.7B Q8_0 and its projector in one llama.cpp worker on a private Unix socket. The [speech service](../docs/service.md) starts it on the first audio and releases it after five idle minutes. The CLI and first-launch wizard share the pins and download logic in [provision.rs](../src/provision.rs).

## Run the server directly

Use a provisioned source checkout for engine diagnostics. From this directory, run the worker in a private temporary directory.

```sh
work=$(mktemp -d)
echo "$work/asr.sock"
./serve.sh cpu "$PWD/models" "$work/cache" "$work/asr.sock"
```

Substitute `vulkan` to test the bundled Vulkan executable. Check its startup output to confirm whether it actually offloaded to a GPU. The bundles and their checksums are pinned in [setup](../setup).

In another terminal at the checkout root, set `ASR_SOCKET` to the printed path. Wait until the health check succeeds before starting the speech tests.

```sh
export ASR_SOCKET=/path/from/the/first/terminal/asr.sock
curl --fail --unix-socket "$ASR_SOCKET" http://localhost/health
./cargo.sh test --locked --test asr -- --ignored
```

Stop the worker with Ctrl+C and remove the temporary directory when finished. Keep raw engine logs private.
