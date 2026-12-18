# Memory-first dictation

**Status** — Implementation plan for the [v2 client contract](service.md#client-contract). Keep the
[single socket-activated service](single-backend.md).

## Decision

Every client uses one live bidirectional stream per recording. A warm engine
can accept audio, detect speech, recognize it and return text with the storage
worker stalled. Clients can immediately paste or insert the final text.
History is an optional asynchronous side effect.

Remove recovery for every client. Resuming an interrupted recording would
require retaining audio or results, reconciling duplicate attempts and
defining a lifetime for private data. Durable recovery would also require a
write before acknowledging success. For live dictation we favor immediate
delivery and shorter data retention. A lost final response can mean dictating
again. A crash can lose queued History entries. A saved entry may exist even
if the final response never reached the client.

This guarantee covers application-controlled I/O during warm dictation.
Startup, profile validation after reconnect, model loading after five idle
minutes, OS page faults and GPU contention remain separate. A portable
installation still needs its drive for binaries, libraries and model files.
Use internal storage for those resources if the external drive must be removable.

## One contract

Replace v1 with the sole published v2 package and
`$XDG_RUNTIME_DIR/voicetype/transcription-v2.sock`. Keep discovery, readiness
watching, profile validation and the existing management socket for administration.
Only `Transcribe` accepts dictation. Source labels affect display only.

1. Open with the protocol version, expected profile, audio format, source
   label and History preference. Validate against the live service and acquire
   one of four recording slots. Return `STARTING` or a clear error.
2. Stream ordered 16 kHz mono PCM16. Check offsets, chunk size, sample limit
   and input timeout. Report analyzed sample positions, speech transitions,
   model phases and replaceable previews. A preview never triggers a paste.
3. Accept one `Finish(total_samples)` and flush the last piece. The client
   may close its upload after Finish and must keep reading the response.
   Closing the upload earlier aborts the recording.
4. On success, make one nonblocking History submission if requested and text
   is nonempty. Send one final event with text or no speech. Report History
   as skipped, queued or unavailable. Queued work can still fail. Each client
   applies the final text at most once.
5. Cancel by dropping the RPC, including while awaiting inference. Observe
   response closure throughout processing. If cancellation wins before
   completion, discard the attempt. Once submitted, a History entry may still
   be saved. Stop queued work, discard late model output and release the slot
   on every exit. A new connection can only start a new recording.

## Implementation order and removals

### 1. Replace the contract and recording lifecycle

- Replace `api/v1/`, its fixtures, generated module references in `build.rs`
  and `src/service/mod.rs`, the example and independent test bindings.
  Remove Resolve, unary Cancel, cancel frames, recording keys, recovery
  windows, replay states and the durable COMMITTED outcome. Keep the stable
  installation UUID and socket ownership checks.
- In `src/service/recordings.rs` remove Ledger, receipt lookup, hashes, prefix
  comparisons, sealing, checkpoints and database work in Drop. Retain only
  stream validation and a small in-memory admission gate shared with
  `admin.rs`. Acquire and check draining atomically. Release by scope.
  Restart and drain must exclude new admissions while checking busy state.
  Derive capture limits from audio policy independently of receipt expiry.
- In `src/service/speech.rs` keep one upload, segmentation and recognition
  pipeline. Preserve bounded piece queues, the transcript size cap, fair
  access to the model and inference deadlines. No storage lock or await
  belongs inside this pipeline. Keep model supervision in `src/server.rs`.

### 2. Remove file dependencies from warm capture and recognition

- In `src/audio.rs` remove WAV creation, sample writes, finalization and
  LastRecording. Keep the in-memory audio encoding in `src/asr.rs`. Bound
  callback and frame queues. A full callback queue must signal recording
  failure without blocking the callback or silently losing samples. Stop
  capture and flush the last frame without waiting on filesystem work.
- Remove the last recording path, retry wiring, RetrySource, retry-only copy
  branch and stale notices from `src/config.rs`, `src/app.rs`,
  `src/dictation/{ports,controller}.rs`, `src/output/paste.rs`,
  `src/ui/{commands,tray}.rs` and `web/`. Preserve copying saved History.
  Never promise a failed paste is in History. Remove obsolete tests and
  imports only after replacing coverage of capture, cancellation and paste.
- In `src/desktop.rs` reuse the validated channel and profile. Remove the
  per-recording registration read, key generation and cancellation RPC.
  Invalidate on disconnect or profile change. Run the existing connection
  checks before a fresh session. Keep settings in memory. Move tray scratch
  files to the private runtime directory and check phase changes for file I/O.
- Preload one Silero session per available slot in `src/dictation/segmenter.rs`
  and service initialization. Reset recurrent state and audio context on
  every checkout, including after cancellation. Snapshot parsed vocabulary
  at stream start. Publish a new snapshot after successful edits and refresh
  external changes off the recording path. Retain the last good snapshot
  on read errors.
- Move periodic provisioning checks in `src/service/local.rs` off the async
  executor. Keep file readiness for cold starts separate from a running
  engine's ability to serve. A slow check must never stall a warm stream.
  Keep bounded asynchronous logging. Move blocking settings and vocabulary
  operations off UI and request threads.

### 3. Isolate History failure

Give one dedicated worker in `src/service/store.rs` exclusive ownership of
the SQLite connection in `src/history.rs`. Open and migrate it there.
The speech service can run with History unavailable. Remove receipt SQL,
temporary result storage and expiry sweeps. Preserve existing dictation rows,
IDs, timestamps and source labels. Drop the obsolete receipt table in a
transaction. Stop using old last.wav files and document their location for
users who want to remove them. Leave user audio untouched during upgrade.

Use one bounded FIFO for inserts, list, delete and flush. Start with 128
pending inserts at the existing 128 KiB text limit (16 MiB of text plus
overhead). Bound management requests separately within the queue. Capture
completion time when enqueuing. Use a nonblocking offer. On saturation
reject the newest save, deliver the text and report the loss. Never spawn
per-recording writers or accumulate waiting senders. A stalled operation
can resume and drain the backlog. Report failed writes without replaying
ambiguous inserts.

List committed rows only. Acknowledge deletion after success. Notify watchers
after writes and expose pending, dropped and failed counts independently
of speech readiness. Bound UI waits and keep the last displayed page during
a stall. Replace the controller's unconditional history_saved claim with
submission status. On shutdown close admission and request a bounded flush.
Report outstanding work at the deadline. An upgrade drain must report failure
if the writer still owns the database. Never wait indefinitely on a thread
join or release the profile lock while the old process can still write.

### 4. Cut over every consumer together

- Update desktop, Python examples, packaging, notices, profile registration,
  doctor, installation instructions and service documentation. Replace the
  owned socket unit during upgrade and reload systemd. Preserve registration,
  enablement and opt-out state. Verify the old listener is gone. Reject
  incompatible clients with an upgrade message. Ship no v1 endpoint or adapter.
- In the agentctl repository replace the vendored schema and fixtures under
  `apps/daemon/api/`, build inputs, speech adapter, socket checks and sandbox
  rules. In daemon `api/dictation.rs` and `transport/dictation.rs` remove
  identity derivation for replay, resolution loops and stored attempt tracking.
  Retain caller authorization, provider binding, revocation and stream limits.
- Update `crates/{protocol,client}/src/dictation.rs`, Android bindings,
  Dictations and VoiceControls. Remove recovery deadlines, pending audio
  archives, reconnect/resend loops and retry controls. Keep bounded live
  buffering, microphone limits and draft editing. On failure release the
  microphone, discard provisional dictation safely and preserve user edits.
  Reconnect only for future recordings. Update both composers and end-to-end
  tests. Release the matching clients and service as one coordinated change.

## Release gates

1. Block the actual storage worker for five minutes after warm-up. Complete
   multiple desktop and agentctl recordings before releasing it. Verify
   speech progress, final delivery and paste, then verify ordered History
   entries once storage resumes. Repeat with History unavailable at startup.
2. Trace the warm path from hotkey to paste. Check file access by thread,
   including registration, detector setup, tray updates and logging. Record
   first frame, first detector progress, inference wait, inference duration,
   Finish to final, paste time and save lag without audio or text.
3. Saturate each queue and simulate a full disk and failed writes. Verify
   bounded memory, explicit errors and successful text delivery despite
   persistence failure. Exercise stalled shutdown and upgrade refusal.
4. Mix four desktop and external streams. Verify a busy fifth request,
   isolated detector state, cancellation during upload and inference,
   disconnect at final delivery, no duplicate paste and prompt slot reuse.
5. Upgrade a disposable existing profile. Verify History, deletion, consent,
   socket activation, cold start and idle unload. Restart mid-recording and
   confirm no resumption. Run Rust, contract, desktop, profile, package and
   agentctl voice and Android suites. Search shipped code, fixtures, UI and
   docs for obsolete endpoints, recovery promises and retry controls.
