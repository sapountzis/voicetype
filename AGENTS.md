# Voice Type

For installation, updates and repair, follow [the installation skill](skills/install-voicetype/SKILL.md).

For development, use `./setup --yes --build-only` for the pinned toolchain and both inference runtimes. Run `./cargo.sh test --locked` and `bash tests/setup.sh`. Package changes also need `./packaging/build.sh` and `./tests/packages.sh`. Use a scratch home for installation tests.

Keep model provisioning in `src/provision.rs` so CLI and GUI share file checks, backend selection and download behavior. Use `Paths` for application storage. Keep models, local state, screenshots from test runs and build output out of source control. Store private notes and mockups in `.local/`. Only put images used by the README in `.github/assets/`.
