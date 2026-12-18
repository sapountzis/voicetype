---
name: install-voicetype
description: Install, update or repair Voice Type offline dictation on Linux for a user, including portable checkouts and unattended model setup.
---

# Install Voice Type

Check Linux architecture, session type, free space and existing launchers. Use `command -v voicetype` and inspect the link target. Prefer the user's existing launcher or portable `run.sh`. Keep the same data directory when updating. A checkout with `setup` uses that script for source builds. A binary distribution contains both CPU and Vulkan runtimes.

Allow about 2.52 GB for a fresh speech download plus space for the application. Check the actual plan with `voicetype setup --dry-run --json` when the launcher exists. The desktop needs X11. Headless provisioning can proceed without a running desktop.

For a new install, use a trusted Voice Type release. With private access, fetch the installer from a specific published tag using authenticated GitHub CLI. Use the same tag for the archive.

```sh
gh release download "$tag" -R sapountzis/voicetype -p install.sh -D "$scratch"
sh "$scratch/install.sh" --version "$tag" --non-interactive --yes --json
```

Use a fresh scratch directory. Add `--portable "$folder"` for a dedicated portable folder. For local builds, use `sh install.sh --from target/dist --non-interactive --yes --json`. If releases are unavailable and the user wants a source install, run `./setup --yes` in the checkout. Surface missing system packages for separate authorization.

Every package contains the desktop and its local speech service. For upgrades follow [Updates](../../docs/installation.md#updates). Keep existing consent and registration intact. Dictation requires a systemd user session. For an unregistered portable, source or opted-out profile, explain that apps on this Linux account can transcribe audio and save text in History. Enable the service with `sharing on` only with user consent. Never switch profiles without the user's approval.

To finish an existing installation, run its launcher with `setup --non-interactive --yes --json`. Use `repair` for corrupt models. Reinstall the application for bundled runtime corruption. Preserve model files, history, settings, vocabulary and autostart preferences.

Run the same launcher with `doctor --probe --json` to activate and check the service. Require exit 0, status `ready`, `verified: true` and `api_ready: true`. Report the launcher, backend, model folder and desktop session. If desktop testing is pending, tell the user to start Voice Type in X11 and try the configured hotkey in an editor.
