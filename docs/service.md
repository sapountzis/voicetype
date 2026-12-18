# Local speech for other apps

Voice Type ships one desktop application with an internal speech service. Install, upgrade and remove them together using the [installation guide](installation.md). The desktop owns the shortcut, microphone, recording cues, paste target, clipboard and last recording. The service runs the detector and model, joins the pieces, applies vocabulary and cleanup, and owns History. Each app controls what happens to its own result.

## Local access and privacy

The desktop and other applications running as your Linux user share one socket-activated service. Standard setup registers a free profile. Portable and source installations and profiles that opted out require explicit consent. Quitting the tray leaves the service available. Running `voicetype sharing off` stops dictation for the desktop and other clients. See the [single backend decision](single-backend.md).

A client supplies its own audio. The public API has no microphone, clipboard, paste, vocabulary management or History browsing operations. The desktop uses a separate per-profile management socket for administration. Neither endpoint opens a network port. Unrestricted programs running as your user share access to that user's files and sockets. Keep the runtime directory and data files outside untrusted sandbox mounts. A shell with ordinary host access retains those permissions.

- The desktop saves recognized text and keeps its last recording for **Retry desktop**. Retrying transcribes that file again and copies the result.
- Other clients opt in to History per recording. A saved result is labeled **Other app**. Deleting it also invalidates recovery. The source label is display metadata.
- All recordings have a 24-hour recovery window from the original start time. A saved result references its History row. For an unsaved result, the receipt temporarily stores the text in the same local database. Access expires at the deadline. The running service purges expired receipts once per minute and on startup. A stopped service can retain expired rows until the next start. Receipts contain no audio.
- Treat recording keys as secrets. Keep them out of logs along with audio, transcripts, vocabulary and personal paths.

## Discover the service

Use gRPC over the Unix stream socket at `$XDG_RUNTIME_DIR/voicetype/transcription-v1.sock`. The user manager holds the listener and starts the service on demand. Check that the directory and socket belong to your UID with modes 0700 and 0600 respectively. Validate peer credentials where the transport exposes them. Never launch a program found on PATH or fall back to TCP.

Call `GetCapabilities` with a short deadline. Require major 1, streaming, the advertised PCM format and readiness. Readiness means speech files are present. Loading starts on the first valid audio. `WatchCapabilities` sends the current snapshot and subsequent readiness changes. Recheck after a disconnect or a socket replacement. A changed profile identity ends recovery for the old profile.

Each profile has one worker with a 120-second startup budget. Automatic mode can fall back to CPU. Four recordings may be active at once. The service queues complete pieces with backpressure and gives each ready recording one inference at a time in FIFO order. Each inference has its own 120-second timeout. After five idle minutes the model unloads. **Restart model** in the tray defers to active recordings.

## Client contract

Pin [transcription.proto](../api/v1/transcription.proto) and [wire fixtures](../api/v1/fixtures.json) from a specific Voice Type release. Both are included under `api/v1/` in the application directory. Generate a client in your own build. Within v1 use additive changes, ignore unknown optional fields and reserve retired numbers and names. A breaking version needs a new package and socket. The management schema is internal.

1. Generate a random 32-byte key. Bind it to the advertised profile bytes and the original Unix timestamp in milliseconds. Use a fresh key for a new recording.
2. Open one bidirectional `Transcribe` stream per attempt. Send `Open` with the identity, major, format and History choice. Wait for `STARTING` before sending audio. Unsupported versions or formats return `UNIMPLEMENTED`.
3. Send signed little-endian 16-bit mono PCM at 16 kHz, without a file header. Start at offset zero and advance in samples. Send even, nonempty chunks up to `max_chunk_bytes` (currently 6,400). Include silence. Honor `max_samples` and the identity lifetime. Fifteen seconds without an expected input frame expires an upload.
4. Read events concurrently. Speech events report analyzed sample positions on transitions and periodically during a steady state. Count silence only from detector progress. Each revision replaces the whole preview. A pause of about two seconds or a piece approaching 30 seconds can produce a revision. The desktop waits for the final result before pasting once.
5. Send `Finish` with the exact total samples. Half-closing alone abandons the upload. Once accepted, finishing proceeds even if the reply is lost. For cancellation, send a Cancel frame or call `Cancel` with the identity. Read the resulting state before deciding what to do next.

Reject invalid audio and version errors at the caller. For `RESOURCE_EXHAUSTED`, allow the queue to drain. For `UNAVAILABLE`, check readiness and the model. For storage failures, check available space and permissions. After ambiguous failures call `Resolve` before retrying.

| Outcome | Client action |
|---|---|
| ACTIVE or FINALIZING | Wait for the original attempt and resolve again. |
| UNKNOWN or INCOMPLETE | Replay the original audio from offset zero under the same identity and storage policy. A saved prefix must match. Accepted Finish seals the length. |
| COMMITTED | Use the returned text once. Repeating Resolve is safe. |
| NO_SPEECH | Finish without inserting text. |
| CANCELLED, DELETED or EXPIRED | Discard the pending result. Never replay it. |

Cancel and commit are serialized. If commit wins, Cancel returns the committed result. Deletion is a separate desktop action. A conflicting attempt returns `ALREADY_EXISTS`. A different profile returns `FAILED_PRECONDITION`.

## Independent example

With a working registered installation and a Python environment, run these commands from the source directory. The [example](../api/example.py) prints the result without adding it to History. The recovery rules above still apply.

```sh
python3 -m venv target/grpc-env
target/grpc-env/bin/python -m pip install grpcio-tools==1.86.1
mkdir -p target/api
target/grpc-env/bin/python -m grpc_tools.protoc -Iapi/v1 \
    --python_out=target/api --grpc_python_out=target/api api/v1/transcription.proto
PYTHONPATH=target/api target/grpc-env/bin/python -B api/example.py tests/fixtures/jfk.wav
```

## Verification

Build both binaries with `./setup --yes --build-only`. Provision the model files under `inference/models/` for the two end-to-end tests. Use the Python environment above. The tests create disposable profiles and leave the installed registration alone.

| Check | Evidence |
|---|---|
| `./cargo.sh test --locked` | Controller delivery and cancellation, segmentation across chunk sizes, queue pressure, long captures, History migration, replay, model idle time, worker crash and fallback. Supervisor tests use a substitute worker. |
| `./tests/profiles.sh` | Registration, explicit switch, rollback and removal against a simulated user manager. Checks generated units with systemd-analyze when available. |
| `target/grpc-env/bin/python -B tests/contract.py` | Real systemd-socket-activate, independently generated bindings, compatibility fixtures, readiness watch, concurrent clients, malformed frames, lost replies, deletion, restart and worker socket inspection. |
| `./tests/desktop.sh --offline` | A registered desktop without a user manager stays in setup and leaves the engine alone. |
| `./tests/desktop.sh` | Recovery of a stopped enabled socket, Xvfb, fixture microphone, private PipeWire, editor and terminal paste, cues, cancellation, shortcut settings, another app writing History, restart and Retry. Install the dependencies listed in the script. The other-app check requires the Python environment. |
| `./tests/desktop.sh --welcome` | First launch, setup with existing model files, a real paste into the practice field and creation of the login launcher in a temporary home. |
| [Package checks](installation.md#local-release-checks) | Debian and portable contents, checksums, installation, upgrade refusal with the desktop lock and data preservation. |

For a release, also check a real user login with socket activation, both package architectures, CPU and physical Vulkan hardware, microphone and desktop. Test first launch, the practice field, tray, login startup, profile changes, upgrade and removal. A simulated user manager or the Vulkan executable running on CPU cannot establish those results.
