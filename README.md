<p align="center">
  <img src="icons/logo.svg" width="72" alt="">
</p>

<h1 align="center">Voice Type</h1>

<p align="center">
  Offline voice dictation for Linux.<br>
  Voice Type runs Qwen3-ASR locally on your CPU or GPU using llama.cpp.
</p>

<p align="center">
  <img src=".github/assets/dictation.gif" width="840" alt="Dictating a note. Ctrl+Space starts recording. Pressing it again pastes “Meet at the trailhead at seven. I’ll bring the coffee.”">
</p>

## Installation

### With an AI agent

Copy this prompt into your coding agent.

```text
Install Voice Type using the official instructions at
https://github.com/sapountzis/voicetype/blob/main/skills/install-voicetype/SKILL.md

Use the latest stable release. Preserve my existing installation path,
settings, models and history. Verify the installation with the installed
launcher’s doctor --json command and tell me how to start dictating.
```

### Linux

Download the Debian package for [x86-64](https://github.com/sapountzis/voicetype/releases/latest/download/voicetype-amd64.deb) or [ARM64](https://github.com/sapountzis/voicetype/releases/latest/download/voicetype-arm64.deb) and open it with your package installer.

Alternatively, install for the current user from a terminal.

```sh
curl -fsSL https://github.com/sapountzis/voicetype/releases/latest/download/install.sh | sh -s -- --app-only
```

Launch **Voice Type** from the application menu. On first run, select **Download and set up** or enter the path to an existing model folder under **Advanced options**. Try a sentence in the practice field, then select **Finish**.

### Portable

Extract the [x86-64](https://github.com/sapountzis/voicetype/releases/latest/download/voicetype-linux-amd64.tar.gz) or [ARM64](https://github.com/sapountzis/voicetype/releases/latest/download/voicetype-linux-arm64.tar.gz) archive into a dedicated folder and run `./run.sh`. The app keeps its settings, models and history in that folder.

### System requirements

- Ubuntu 24.04 or Linux Mint 22 on x86-64 or ARM64
- X11 session, system tray and microphone
- 2.52 GB for the speech model, plus space for the application

## Usage

Press <kbd>Ctrl</kbd> + <kbd>Space</kbd> in a text field and speak after the tone. Press the shortcut again to paste the transcript, or <kbd>Esc</kbd> to cancel.

Choose **Open voicetype** in the system tray to see **History** and copy a previous transcript. Saving happens in the background. If a recording is interrupted, start a new one.

Voice Type uses one [local speech service](docs/service.md) per Linux user. Dictation requires a systemd user session. Apps on your account can transcribe audio offline and save results as **Other app** in History. They leave the clipboard, paste target and desktop recording alone.

## Features

- Automatic language detection for each recording
- Transcription during pauses while you speak
- Custom vocabulary for names and technical terms
- Vulkan acceleration with automatic CPU fallback

## Configuration

Open **Settings** to change the shortcut, edit your vocabulary or start Voice Type at login. For model paths, backend selection and unattended setup, see the [installation guide](docs/installation.md).

## Privacy

Voice Type processes audio locally. It keeps live audio in memory and queues completed transcripts for SQLite History. Pending entries can be lost on a crash or storage failure. See [storage and upgrades](docs/installation.md#updates).

Voice Type uses the clipboard to paste text. Clipboard managers and destination apps may retain a copy.

[Desktop diagnostics](docs/installation.md#desktop-diagnostics) stay local. They record activity times, durations, paste shortcuts and outcomes. They exclude speech, transcripts, vocabulary, clipboard contents and destination app names.

## Documentation

[Installation](docs/installation.md) · [Troubleshooting](docs/installation.md#troubleshooting) · [Storage](docs/installation.md#storage) · [Inference](inference/README.md)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for build instructions, tests and bug reports.

## License

Voice Type is free to use at home and at work. The [Apache License 2.0 with the Commons Clause](LICENSE) prohibits selling Voice Type or offering a paid product or service whose value comes entirely or substantially from Voice Type.

The speech model, runtimes and fonts have [separate licenses](docs/third-party.md).
