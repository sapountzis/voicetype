# Installing Voice Type

Voice Type targets Linux Mint 22 and Ubuntu 24.04 on X11. The desktop needs a microphone, an X11 session and a tray. The command line works without a display on systems with the desktop libraries installed. Automated builds target amd64 and arm64.

## Choose an installation

If you have a [release](https://github.com/sapountzis/voicetype/releases) or a local build, run `uname -m` to find your package. Choose the desktop package for app menu integration and automatic dependency installation. Choose portable to keep your data beside the app.

| Machine | Desktop | Portable |
|---|---|---|
| `x86_64` (Intel or AMD) | `voicetype-amd64.deb` | `voicetype-linux-amd64.tar.gz` |
| `aarch64` (64-bit ARM) | `voicetype-arm64.deb` | `voicetype-linux-arm64.tar.gz` |

If you have a source checkout, [build from source](#build-from-source). For automation, see [terminal installation](#terminal-installation) and [unattended operation](#unattended-operation).

## Desktop

1. Open the matching `.deb` with your package installer. Launch **Voice Type** from the app menu.
2. Check the microphone, processing backend and free space in the welcome window. Choose **Download and set up** to fetch Qwen3-ASR and its projector (2.52 GB combined). You can pause and resume the download.
3. Wait for **Ready to listen**. Press **Ctrl+Space**, say a short sentence, then press **Ctrl+Space** again. Check the text in the practice field and choose **Finish**.

The package contains llama.cpp for CPU and Vulkan, ONNX Runtime and Silero VAD. Automatic mode probes the bundled Vulkan engine and falls back to CPU if GPU startup fails. Under **Advanced options** you can choose a backend or a model folder. A model folder contains `asr/ggml-org/Qwen3-ASR-1.7B-GGUF/` with both GGUF files. Select an existing collection to reuse it in place.

## Local apps

Every installation includes the desktop and its speech service. Run only the usual Voice Type launcher. The first audio loads the model. Five idle minutes release it. Quitting the tray leaves other clients' dictations running.

Dictation requires a systemd user session. Standard setup registers a free profile automatically. Portable and source installations and profiles that opted out ask you to **Enable speech service**. Apps on the same account can submit audio and save text in History. Closing the prompt leaves dictation off. See [local access and privacy](service.md).

Use `voicetype sharing` to check registration, `voicetype sharing on` to enable or repair it and `voicetype sharing off` to stop all dictation for this profile. Only one installation can register at a time. From the desired installation, use `voicetype sharing switch` to replace the registration explicitly. Substitute `./run.sh` for portable and source builds.

## Portable

Extract `voicetype-linux-amd64.tar.gz` or `voicetype-linux-arm64.tar.gz` into a dedicated folder and run `./run.sh`. The archive contains the application under `app/`. The launcher keeps runtime data beside it. Follow the [update procedure](#updates) before replacing `app/` and `run.sh`. Keep `state/` and `inference/`.

## Terminal installation

With local build artifacts, choose **one** command from the source directory. The first two defer speech setup to the welcome window. The third downloads the speech files immediately.

```sh
./install.sh --from target/dist --app-only
./install.sh --from target/dist --portable "$HOME/apps/voicetype" --app-only
./install.sh --from target/dist --non-interactive --yes --json
```

For a published release, use its `install.sh` with `--version vX.Y.Z` in place of `--from target/dist`. Omitting both selects the latest published release. Private releases need authenticated GitHub CLI access. For public releases the installer can use curl. It checks the archive against the release checksum and uses GitHub CLI attestation verification for immutable releases downloaded through authenticated gh. A checksum distributed with a mutable release detects corruption and depends on trust in that release.

The installer needs Bash, curl, coreutils, tar, gzip and flock, plus the same shared libraries as the desktop package. It runs as the current user. The default destination is `~/.local/lib/voicetype`, with a link in `~/.local/bin` and an application menu entry. Portable mode leaves launcher integration to you. Rerun the same installer against the same location to update. Quit Voice Type first.

## Updates

The v2 speech service requires matching client updates. Existing History
survives the upgrade. The service removes obsolete recovery receipts when it
opens the database. Voice Type no longer records a retry file. An older
installation may have left `last.wav` in `state/` or
`~/.local/state/voicetype/`. You can remove this audio file if you no longer
need it. Interrupted dictations cannot be resumed.

Finish current dictations and quit Voice Type from the tray. The user installer and source setup check for a running desktop and drain the existing service before replacement. If an update is deferred, finish the active work and retry.

For manual archive replacement or a Debian package upgrade, first check `voicetype sharing`. If registered, stop the listener with `systemctl --user stop voicetype.socket` after finishing all dictations. Run `voicetype --drain` to stop any remaining legacy daemon. Update the package and launch the desktop to restart an enabled listener. Run `voicetype doctor --probe` to verify it. Each user manages their own registration.

## Unattended operation

Use the installed command, or substitute the portable launcher `./run.sh`.

```sh
voicetype setup --dry-run --json
voicetype setup --non-interactive --yes --json
voicetype doctor --json
voicetype models list
voicetype repair --non-interactive --yes
```

Setup and repair verify speech files and replace missing or damaged ones. `--backend auto|cpu|vulkan` and `--models-dir /absolute/path` persist after successful setup. `--portable DIR` selects a portable data root for a command. Use the same root for subsequent commands. The archive launcher supplies it automatically.

JSON goes to stdout. Exit zero means the command succeeded. A dry run may succeed with status `incomplete`. Model setup can finish with status `unregistered` or `unavailable`. Doctor checks files, registration and the active listener without activating the service. It returns nonzero for missing or damaged files or an unavailable listener. Check `installed`, `verified`, `registered`, `listening`, `issues`, `desktop_session`, `backend`, `download_bytes` and `models_dir`. Use `doctor --probe --json` to activate the service and check the API and profile identity (`api_ready`). A live microphone and successful paste require desktop testing. Reinstall the package to replace damaged bundled runtimes.

## Troubleshooting

| Symptom | What to try |
|---|---|
| Voice Type asks for X11 | Check `echo "$XDG_SESSION_TYPE"`. If it says `wayland`, log out, choose an X11 session on the login screen and sign back in. |
| Setup wants to download files you already have | In **Advanced options**, select the directory **containing** `asr/`. For a portable copy this is usually `inference/models/`. |
| Download stopped | Choose **Resume**. For a terminal install, rerun `voicetype setup`. Use `voicetype repair` if verification reports a damaged speech file. |
| The app opens but the shortcut does nothing | Check for **Ready** in the tray. In **Settings**, try a different shortcut if the current one is taken. |
| Speech recognition stops | Finish active dictations and choose **Restart model** in the tray. If GPU startup keeps failing, quit the app, run `voicetype setup --backend cpu` and relaunch. |
| Speech service unavailable | Run `voicetype doctor`. In your user session, check `systemctl --user status voicetype.socket`. To restore a missing listener, run `voicetype sharing on`. |
| Voice Type uses the wrong microphone or hears nothing | Choose the default input in your system sound settings. Check the input meter and mute switch, then try another dictation. |
| Text did not appear at the cursor | Open **History**, select the dictation and choose **Copy**. If the entry is missing, dictate again. |

For a portable copy or source checkout, replace `voicetype` with `./run.sh` in the commands above.

### Desktop diagnostics

The desktop app writes one line per event. It keeps up to seven daily files in a private directory. Dates and timestamps use UTC.

- Standard installations use `${XDG_STATE_HOME:-$HOME/.local/state}/voicetype/logs/desktop/`.
- Portable and source installations use `state/logs/desktop/`.

To follow today's file from a source or portable installation, run

```sh
tail -F "state/logs/desktop/voicetype.$(date -u +%F).log"
```

Find the `dictation.finished` event near the time of the problem. Use its `run` and `session` values together because session numbers restart with the app. For example, to see one attempt across the retained files, substitute the identifiers from your log.

```sh
grep -hE 'run=1797000000000-12345 .*session=3([^0-9]|$)' state/logs/desktop/voicetype.*.log
```

Check `outcome`, `history.submission` and any failure stage. Queued entries appear after a successful database write. A successful paste means Voice Type sent the shortcut. The destination app does not confirm that it accepted the text.

For desktop debug events, quit from the tray and launch with `VOICETYPE_LOG=debug ./run.sh` or `VOICETYPE_LOG=debug voicetype`. Launch normally again to return to the default level. If Voice Type cannot open its log directory, diagnostics go to the terminal.

Logs include activity times and durations. Review excerpts before sharing. Older `logs/voicetype.log` and `logs/server.log` files may contain app names or personal paths and remain untouched. For raw engine diagnostics, see [running the server directly](../inference/README.md#run-the-server-directly).

## Storage

| Contents | Standard defaults | Portable defaults |
|---|---|---|
| Settings, runtime preferences, vocabulary | `~/.config/voicetype/` | `state/` |
| Models | `~/.local/share/voicetype/models/` | `inference/models/` |
| History | `~/.local/share/voicetype/history.db` | `state/history.db` |
| Logs, last recording | `~/.local/state/voicetype/` | `state/` |
| Inference caches | `~/.cache/voicetype/` | `inference/cache/` |

The standard layout honors absolute XDG base directory overrides.

## Uninstall

Turn off **Start at login** in **Settings**, then quit Voice Type from the tray. For a registered installation run `voicetype sharing off` before removing the files. Run `voicetype --drain` to stop any remaining legacy daemon. Substitute `./run.sh` for a portable archive. For a source checkout, `./setup --uninstall` handles both steps.

- **Debian package** — Remove `voicetype` in your package manager.
- **Terminal installation** — Remove `~/.local/bin/voicetype`, `~/.local/share/applications/voicetype.desktop` and `~/.local/lib/voicetype/`. If you set `XDG_DATA_HOME`, the menu entry is under `$XDG_DATA_HOME/applications/`.
- **Portable** — Back up `state/` and `inference/models/` before deleting the folder.

Removing a standard installation leaves your data in the [storage locations](#storage) above.

## Build from source

```sh
./setup                    # build, provision models, link ~/.local/bin/voicetype
./run.sh                   # use this checkout
./setup --uninstall        # remove the command link
```

Run `./setup --help` for platform requirements. Missing OS packages are listed for manual installation. A clean build downloads about 2.9 GB including the speech files. The Rust toolchain, build headers and runtime libraries stay in the checkout. Run `./setup` after updating the source.

## Local release checks

```sh
./setup --yes --build-only
./cargo.sh test --locked
bash tests/setup.sh
./packaging/build.sh
./tests/packages.sh
```

Packages and checksums land in `target/dist/`. See [Preparing a release](../CONTRIBUTING.md#preparing-a-release) for the GitHub workflow.
