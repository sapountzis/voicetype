# Contributing to Voice Type

## Report a bug

Include your Linux distribution, CPU architecture, session type (X11 or Wayland), install method and the shortest steps that reproduce the problem. Describe what you expected and what happened.

For setup or transcription problems, run `voicetype doctor --json` or `./run.sh doctor --json`. Share the status, backend and relevant issues. Redact personal paths. Use a made-up sentence for reproduction and keep recordings, history databases, vocabulary and unedited logs out of reports.

For suspected vulnerabilities, follow the [security policy](SECURITY.md).

## Build and test

Start in a fresh checkout. Run `./setup --help` for system requirements. The build downloads the pinned tools and runtimes. It skips speech model provisioning and leaves your existing launcher alone.

```sh
./setup --yes --build-only
./cargo.sh test --locked
bash tests/setup.sh
./tests/profiles.sh
node --test tests/diagnostics.js
```

The webview diagnostics tests use Node's built-in test runner. For new desktop events, use stable event names and explicit fields. Keep text, paths, command payloads and raw errors out of logs at every level. Prefer a safe error category and record the failure where its outcome is decided.

For changes to the installer or packages, also run the [local release checks](docs/installation.md#local-release-checks).

To try the desktop app in this checkout, run `./run.sh` in X11 and complete the welcome screen. You can point **Advanced options** at an existing [model folder](docs/installation.md#desktop).

Follow the [integration test guide](docs/service.md#verification) for changes to dictation, History or the service. Provision speech files first. The [desktop test](tests/desktop.sh) uses a private X display, audio server, fixture microphone and scratch profile under `target/`. Its header lists extra dependencies.

## Submit a change

Keep the change focused. Include a regression test for bug fixes, explain how you tested the change and mention any desktop behavior you could not verify. Keep local state, models and build outputs out of commits.

## Preparing a release

Merge the changes into `main`. In **Actions → Release → Run workflow**, select `main` and choose a version option. Leave the version files and tags to the workflow.

| Option | Result from 0.1.0 |
|---|---|
| `check` (default) | Build and test both architectures without changing Git or creating a draft |
| `initial` | First release at the current version, `v0.1.0` |
| `patch` | `v0.1.1` |
| `minor` | `v0.2.0` |
| `major` | `v1.0.0` |

For the first release, the equivalent terminal command is

```sh
gh workflow run release.yml -R sapountzis/voicetype --ref main -f bump=initial
```

Both Linux builds must pass before the workflow pushes the version commit (if needed) and tag together. If `main` changes during the build, start a new run. If draft creation fails after the push, use the existing tag and that run’s artifacts to finish the draft. The artifacts expire after seven days.

In **Releases**, review the generated notes, `install.sh`, both Debian packages, both portable archives and both checksum files. Test the downloads before selecting **Publish release**.
