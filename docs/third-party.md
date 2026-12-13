# Third-party licenses

The build fetches the runtimes and the app fetches speech files from their publishers. Each download is pinned and checked by SHA-256. None of them needs a Hugging Face account or login.

| Download | Files | License |
|---|---|---|
| Qwen3-ASR 1.7B, speech to text, from [ggml-org/Qwen3-ASR-1.7B-GGUF](https://huggingface.co/ggml-org/Qwen3-ASR-1.7B-GGUF) | `Qwen3-ASR-1.7B-Q8_0.gguf`, `mmproj-Qwen3-ASR-1.7B-Q8_0.gguf` | Apache-2.0 |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) b12845, CPU and Vulkan builds | `llama-b12845-bin-ubuntu-{vulkan-,}{x64,arm64}.tar.gz` | MIT |
| [Silero VAD](https://github.com/snakers4/silero-vad) v6.3 | `silero_vad.onnx` | MIT |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime) 1.22.0, from Microsoft's PyPI wheel | `libonnxruntime.so.1.22.0` | MIT |

The bundled fonts are under the SIL Open Font License. Their license files are in [web/fonts](../web/fonts).

Both release formats include Rust dependency licenses and links to the exact crate sources in `licenses/Rust.txt`. Look under `app/` in a portable installation or `/usr/lib/voicetype/` in a Debian installation. The Commons Clause applies to Voice Type itself. Dependencies retain their upstream licenses.
