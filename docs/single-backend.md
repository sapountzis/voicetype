# One speech service per Linux user

## Decision

The desktop and other local clients use the same socket-activated speech
service. The systemd user manager owns the listener at
`$XDG_RUNTIME_DIR/voicetype/transcription-v2.sock`. The daemon accepts exactly
one inherited listener and checks that it belongs to the registered profile.

Starting a second daemon when the listener is unavailable can leave that
daemon holding the engine lock. Later socket activation then fails, even
though the model files are ready. Keeping one activation path prevents this
conflict while allowing clients to reconnect after a restart.

## Startup and recovery

1. The desktop checks that the registration matches its installation and
   data directory, then connects to the public socket.
2. If the connection fails, the desktop checks the socket unit. It can start
   an enabled, inactive socket or wait for activation already in progress.
   It leaves disabled, masked and failed units alone.
3. Before enabling hotkeys, the desktop verifies the profile UUID, v2 protocol,
   streaming support, audio format and model readiness. The first audio loads
   the model. Five idle minutes release it.

The daemon keeps the engine lock and uses separate sockets for management
and inference. Quitting the tray leaves the service available to other clients.

## Migration and verification

Existing registrations retain their profile UUID. Portable and source
installations without a registration ask for consent before enabling the
service. The legacy `private` file records an opt-out. Use `sharing on` to
enable or repair the service and `sharing switch` to replace another profile.
Running `sharing off` stops dictation for that profile.

Finish active dictations and quit the tray before an upgrade. The installer
drains the idle daemon before replacing the application. See the
[installation guide](installation.md#updates) for package-specific steps.

The [service tests](service.md#verification) cover registration rollback,
first-run consent, recovery of a stopped listener, unavailable user sessions
and reconnection after a daemon restart. Use `voicetype doctor` for passive
checks and `voicetype doctor --probe` to activate and verify the service.
