# Local speech for other apps

Voice Type ships one desktop application with an internal speech service. Install, upgrade and remove them together using the [installation guide](installation.md). The desktop owns the shortcut, microphone, recording cues, paste target, and clipboard. The service runs the detector and model, joins the pieces, applies vocabulary and cleanup, and owns History. Each app controls what happens to its own result.

## Local access and privacy

The desktop and other applications running as your Linux user share one socket-activated service. Standard setup registers a free profile. Portable and source installations and profiles that opted out require explicit consent. Quitting the tray leaves the service available. Running `voicetype sharing off` stops dictation for the desktop and other clients. See the [single backend decision](single-backend.md).

A client supplies its own audio. The public API has no microphone, clipboard, paste, vocabulary management or History browsing operations. The desktop uses a separate per-profile management socket for administration. Neither endpoint opens a network port. Unrestricted programs running as your user share access to that user's files and sockets. Keep the runtime directory and data files outside untrusted sandbox mounts. A shell with ordinary host access retains those permissions.

- Live audio stays in memory. An interrupted recording ends immediately. Start a new recording to dictate again.
- The desktop requests History for completed text. Other clients can opt in per recording. The source label only affects display. A single worker saves queued entries in order. History displays committed entries. If storage stalls, up to 128 inserts can wait in memory. Further saves are declined. A crash or failed write can lose pending entries.
- Keep audio, transcripts, vocabulary and personal paths out of logs. See the [memory-first design](memory-first-dictation.md).

## Discover the service

Use gRPC over the Unix stream socket at `$XDG_RUNTIME_DIR/voicetype/transcription-v2.sock`. The user manager holds the listener and starts the service on demand. Check that the directory and socket belong to your UID with modes 0700 and 0600 respectively. Validate peer credentials where the transport exposes them. Never launch a program found on PATH or fall back to TCP.

Call `GetCapabilities` with a short deadline. Require major 2, streaming, the advertised PCM format and readiness. Readiness means the engine is warm or its speech files are present. Loading starts on the first valid audio. `WatchCapabilities` sends the current snapshot and subsequent readiness changes. Recheck after a disconnect or a socket replacement.

Each profile has one worker with a 120-second startup budget. Automatic mode can fall back to CPU. Four recordings may be active at once. The service queues complete pieces with backpressure and gives each ready recording one inference at a time in FIFO order. Each inference has its own 120-second timeout. After five idle minutes the model unloads. **Restart model** in the tray defers to active recordings.

## Client contract

Pin [transcription.proto](../api/v2/transcription.proto) and [wire fixtures](../api/v2/fixtures.json) from a specific Voice Type release. Both are included under `api/v2/` in the application directory. Generate a client in your own build. Within v2 use additive changes, ignore unknown optional fields and reserve retired numbers and names. A breaking version needs a new package and socket. The management schema is internal.

1. Open a bidirectional `Transcribe` stream with major 2, the advertised profile, format, source label and History preference. Wait for `STARTING`.
2. Stream mono signed PCM16 little-endian samples at 16 kHz. Start at offset zero, advance in samples and include silence. Send even, nonempty chunks up to `max_chunk_bytes` (6,400). Respect `max_samples` and the 15-second idle timeout.
3. Read concurrently. Count silence from analyzed sample positions. Each revision replaces the preview. Only a final result should trigger insertion.
4. Send `Finish` with the exact total samples. Keep reading until the single final event. Empty text means no speech. The History status is `SKIPPED`, `QUEUED` or `UNAVAILABLE`. Delivery never waits for a database commit.
5. Cancel by closing the RPC. A response lost after completion can leave a saved History entry. Never resend the stream. On a busy or unavailable service, check readiness before starting a new recording.

## Independent example

With a working registered installation and a Python environment, run these commands from the source directory. The [example](../api/example.py) prints the result without adding it to History.

```sh
python3 -m venv target/grpc-env
target/grpc-env/bin/python -m pip install grpcio-tools==1.86.1
mkdir -p target/api
target/grpc-env/bin/python -m grpc_tools.protoc -Iapi/v2 \
    --python_out=target/api --grpc_python_out=target/api api/v2/transcription.proto
PYTHONPATH=target/api target/grpc-env/bin/python -B api/example.py tests/fixtures/jfk.wav
```

## Verification

Build both binaries with `./setup --yes --build-only`. Provision the model files under `inference/models/` for the two end-to-end tests. Use the Python environment above. The tests create disposable profiles and leave the installed registration alone.

| Check | Evidence |
|---|---|
| `./cargo.sh test --locked` | Controller delivery and cancellation, segmentation across chunk sizes, queue pressure, long captures, History migration, storage saturation, model idle time, worker crash and fallback. Supervisor tests use a substitute worker. |
| `./tests/profiles.sh` | Registration, explicit switch, rollback and removal against a simulated user manager. Checks generated units with systemd-analyze when available. |
| `target/grpc-env/bin/python -B tests/contract.py` | Real systemd-socket-activate, independently generated bindings, compatibility fixtures, readiness watch, concurrent clients, malformed frames, disconnects, blocked storage, deletion, restart and worker socket inspection. |
| `./tests/desktop.sh --offline` | A registered desktop without a user manager stays in setup and leaves the engine alone. |
| `./tests/desktop.sh` | Recovery of a stopped enabled socket, Xvfb, fixture microphone, private PipeWire, editor and terminal paste, cues, cancellation, shortcut settings, another app writing History, restart and reconnect. Install the dependencies listed in the script. The other-app check requires the Python environment. |
| `./tests/desktop.sh --welcome` | First launch, setup with existing model files, a real paste into the practice field and creation of the login launcher in a temporary home. |
| [Package checks](installation.md#local-release-checks) | Debian and portable contents, checksums, installation, upgrade refusal with the desktop lock and data preservation. |

For a release, also check a real user login with socket activation, both package architectures, CPU and physical Vulkan hardware, microphone and desktop. Test first launch, the practice field, tray, login startup, profile changes, upgrade and removal. A simulated user manager or the Vulkan executable running on CPU cannot establish those results.
