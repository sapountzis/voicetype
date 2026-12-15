use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent, Wry};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::asr::Asr;
use crate::audio::{LastRecording, Microphone, recording_sound};
use crate::autostart::Autostart;
use crate::config::{Paths, Settings};
use crate::dictation::ports::{CancelSource, Command, Notice, Phase, RetrySource, Voice};
use crate::dictation::{Channels, Controller, Deps, segmenter};
use crate::history::History;
use crate::output::paste::Paste;
use crate::server::{Server, supervise};
use crate::ui::commands::{self, AppState};
use crate::ui::tray::{Action, Tray};
use crate::ui::hotkeys::{self, GlobalKeys};
use crate::ui::indicator;

use crate::provision::{self, Backend, Options, Report, ONNX, SILERO};

const SERVER_LOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// At most 30 voice events per second
const VOICE_INTERVAL: Duration = Duration::from_millis(33);

struct ServerTask {
    shutdown: CancellationToken,
    task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

pub fn run(paths: Paths) -> anyhow::Result<i32> {
    let (_guard, dropped) = crate::diagnostics::init(&paths);
    info!(event = "app.started", version = env!("CARGO_PKG_VERSION"), arch = std::env::consts::ARCH, portable = paths.portable.is_some());
    let result = desktop(paths);
    info!(event = "app.stopped", exit_code = result.as_ref().ok(), dropped_lines = dropped.dropped_lines());
    result
}

fn inspect(paths: &Paths) -> anyhow::Result<(Report, Options)> {
    let options = Options::load(paths).inspect_err(|e| error!(event = "runtime.options_failed", reason = %crate::diagnostics::reason(e)))?;
    let report = provision::inspect(paths, &options, false).inspect_err(|_| error!(event = "runtime.inspect_failed"))?;
    info!(event = "runtime.checked", status = report.status, backend = report.backend.name(),
        desktop = report.desktop_session, issues = report.issues.len());
    Ok((report, options))
}

fn desktop(paths: Paths) -> anyhow::Result<i32> {
    let (report, options) = inspect(&paths)?;
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            info!(event = "app.reactivated");
            open_main(app);
        }))
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(StateFlags::SIZE)
                .with_denylist(&[indicator::LABEL])
                .build(),
        )
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(paths.clone())
        .manage(Mutex::new(CancellationToken::new()))
        .invoke_handler(tauri::generate_handler![
            crate::ui::diagnostics::report_ui,
            setup_info,
            prepare_speech,
            pause_setup,
            start_desktop,
            commands::get_phase,
            commands::history_list,
            commands::history_delete,
            commands::retry,
            commands::cancel,
            commands::hide_pill,
            commands::hide_main,
            commands::settings_get,
            commands::hotkey_pause,
            commands::hotkey_resume,
            commands::hotkey_set,
            commands::start_at_login_set,
            commands::vocabulary_set,
        ])
        .setup(move |app| {
            if report.status == "ready" && report.desktop_session != "wayland" {
                setup(app.handle(), paths.clone(), report, options.backend)?;
            } else {
                open_main(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
                && window.try_state::<ServerTask>().is_some()
            {
                api.prevent_close();
                if window.hide().is_err() { warn!(event = "ui.hide_failed", window = "main"); }
            }
        })
        .build(tauri::generate_context!())
        .inspect_err(|_| error!(event = "app.build_failed"))?;

    Ok(app.run_return(|app, event| {
        if let RunEvent::Exit = event {
            app.state::<Mutex<CancellationToken>>().lock().unwrap().cancel();
            let Some(server) = app.try_state::<ServerTask>() else { return };
            server.shutdown.cancel();
            if let Some(task) = server.task.lock().unwrap().take()
                && tauri::async_runtime::block_on(task).is_err()
            {
                error!(event = "server.join_failed");
            }
        }
    }))
}

#[tauri::command]
fn setup_info(app: AppHandle<Wry>, paths: tauri::State<Paths>) -> Result<Option<(Report, Options, bool)>, String> {
    use cpal::traits::HostTrait;
    if app.try_state::<ServerTask>().is_some() { return Ok(None); }
    let (report, options) = inspect(&paths).map_err(|e| e.to_string())?;
    let mic = cpal::default_host().default_input_device().is_some();
    info!(event = "setup.checked", microphone = mic);
    Ok(Some((report, options, mic)))
}

#[tauri::command]
async fn prepare_speech(app: AppHandle<Wry>, options: Options) -> Result<(), String> {
    if app.try_state::<ServerTask>().is_some() { return Err("Already running".into()); }
    let cancel = CancellationToken::new();
    *app.state::<Mutex<CancellationToken>>().lock().unwrap() = cancel.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let started = Instant::now();
        let stage = std::cell::Cell::new("starting");
        let result = provision::prepare(&app.state::<Paths>(), &options, true, &cancel, |progress| {
            if stage.replace(progress.stage) != progress.stage {
                info!(event = "setup.progress", stage = progress.stage);
            }
            let _ = app.emit_to("main", "setup-progress", progress);
        });
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let stage = stage.get();
        match &result {
            Ok(_) => info!(event = "setup.completed", elapsed_ms),
            Err(_) if cancel.is_cancelled() => info!(event = "setup.paused", stage, elapsed_ms),
            Err(e) => error!(event = "setup.failed", stage, elapsed_ms, reason = %crate::diagnostics::reason(e)),
        }
        result.map(|_| ()).map_err(|e| format!("{e:#}"))
    }).await.inspect_err(|_| error!(event = "setup.worker_failed")).map_err(|e| e.to_string())?
}

#[tauri::command]
fn pause_setup(app: AppHandle<Wry>) {
    app.state::<Mutex<CancellationToken>>().lock().unwrap().cancel();
}

#[tauri::command]
fn start_desktop(app: AppHandle<Wry>, paths: tauri::State<Paths>) -> Result<(), String> {
    if app.try_state::<ServerTask>().is_some() { return Ok(()); }
    let (report, options) = inspect(&paths).map_err(|e| e.to_string())?;
    if report.status != "ready" { return Err("Setup is incomplete".into()); }
    setup(&app, paths.inner().clone(), report, options.backend).map_err(|e| format!("{e:#}"))
}

fn initialize<T, E>(stage: &'static str, result: Result<T, E>) -> Result<T, E> {
    result.inspect_err(|_| error!(event = "desktop.init_failed", stage))
}

fn setup(app: &AppHandle<Wry>, paths: Paths, report: Report, requested: Backend) -> anyhow::Result<()> {
    let started = Instant::now();
    initialize("settings_dir", std::fs::create_dir_all(paths.settings.parent().unwrap()))?;
    initialize("history_dir", std::fs::create_dir_all(paths.history.parent().unwrap()))?;
    initialize("tray_dir", std::fs::create_dir_all(&paths.tray))?;
    let vad = initialize("vad", segmenter::silero(&paths.resources.join(ONNX), &paths.resources.join(SILERO)))?;
    let history = Arc::new(Mutex::new(initialize("history", History::open(&paths.history))?));
    {
        let app = app.clone();
        history.lock().unwrap().on_change(move || {
            if app.emit_to("main", "history-changed", ()).is_err() { warn!(event = "ui.emit_failed", channel = "history"); }
        });
    }

    let address = initialize("bind", std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|s| s.local_addr()))?.to_string();
    let (controller, channels) = Controller::new(Deps {
        microphone: Arc::new(Microphone { path: paths.last_recording.clone() }),
        last_recording: Arc::new(LastRecording { path: paths.last_recording.clone() }),
        transcriber: Arc::new(Asr::new(&address)),
        output: Arc::new(Paste { app: app.clone() }),
        history: history.clone(),
        vad,
        vocabulary: paths.vocabulary.clone(),
    });
    let Channels { commands, phase, voice, notices, server } = channels;

    let settings = Settings::load(&paths.settings).unwrap_or_else(|e| {
        warn!(event = "settings.read_failed", fallback = "defaults", reason = %crate::diagnostics::reason(&e));
        Settings::default()
    });
    let keys = initialize("hotkeys", GlobalKeys::connect(None, {
        let commands = commands.clone();
        move |key| {
            let command = match key {
                hotkeys::Action::Dictation => Command::Toggle,
                hotkeys::Action::Cancel => Command::Cancel(CancelSource::Hotkey),
            };
            debug!(event = "hotkey.pressed", action = ?key);
            if commands.send(command).is_err() { error!(event = "command.send_failed", source = "hotkey"); }
        }
    }))?;
    let hotkey_error = hotkeys::register(&keys, &settings.hotkey).err();
    let launcher = initialize("launcher", paths.launcher())?;
    app.manage(AppState {
        commands: commands.clone(),
        phase: phase.clone(),
        history,
        autostart: initialize("autostart", Autostart::new(&launcher))?,
        settings: Mutex::new(settings),
        hotkey_error: Mutex::new(hotkey_error),
        keys,
        paths: paths.clone(),
    });

    initialize("indicator", indicator::create(app))?;
    let tray = initialize("tray", Tray::create(app, &paths.tray, {
        let commands = commands.clone();
        move |app, action| match action {
            Action::Open => open_main(app),
            Action::Retry => {
                let _ = commands.send(Command::Retry(RetrySource::Tray));
            }
            Action::RestartServer => {
                let _ = commands.send(Command::RestartServer);
            }
            Action::Quit => {
                let _ = app.save_window_state(StateFlags::SIZE);
                app.exit(0);
            }
        }
    }))?;

    tauri::async_runtime::spawn(controller.run());
    tauri::async_runtime::spawn(forward(app.clone(), tray, notices, phase, voice));

    let shutdown = CancellationToken::new();
    let task = tauri::async_runtime::spawn(supervise(
        Server {
            script: paths.resources.join("inference/serve.sh"),
            models: report.models_dir,
            cache: paths.cache.clone(),
            backend: report.backend,
            fallback: report.backend == Backend::Vulkan && requested == Backend::Auto,
            address,
            load_timeout: SERVER_LOAD_TIMEOUT,
            poll: Duration::from_millis(500),
        },
        server,
        commands,
        shutdown.clone(),
    ));
    app.manage(ServerTask { shutdown, task: Mutex::new(Some(task)) });
    info!(event = "desktop.initialized", elapsed_ms = started.elapsed().as_millis() as u64);
    Ok(())
}

/// Notices go first (`biased`), so a check mark always reaches the pill before the phase that hides it.
async fn forward(
    app: AppHandle<Wry>,
    tray: Tray<Wry>,
    mut notices: mpsc::UnboundedReceiver<Notice>,
    mut phase: watch::Receiver<Phase>,
    mut voice: watch::Receiver<Voice>,
) {
    let mut last_voice = Instant::now();
    let mut recording = false;
    let mut voice_failed = false;
    loop {
        tokio::select! {
            biased;
            Some(notice) = notices.recv() => {
                indicator::show(&app);
                if app.emit_to(indicator::LABEL, "notice", &notice).is_err() { warn!(event = "ui.emit_failed", channel = "notice"); }
            }
            Ok(()) = phase.changed() => {
                let p = *phase.borrow_and_update();
                if recording != (p == Phase::Recording) {
                    recording = p == Phase::Recording;
                    recording_sound(recording);
                }
                if matches!(p, Phase::Recording | Phase::Transcribing) {
                    indicator::show(&app);
                }
                tray.show(p);
                hotkeys::follow_phase(&app.state::<AppState>().keys, p);
                if app.emit("phase", p).is_err() { warn!(event = "ui.emit_failed", channel = "phase"); }
            }
            Ok(()) = voice.changed() => {
                tokio::time::sleep_until((last_voice + VOICE_INTERVAL).into()).await;
                last_voice = Instant::now();
                let v = *voice.borrow_and_update();
                if app.emit_to(indicator::LABEL, "voice", v).is_err() && !voice_failed {
                    warn!(event = "ui.emit_failed", channel = "voice");
                    voice_failed = true;
                }
            }
            else => break,
        }
    }
}

fn open_main(app: &AppHandle<Wry>) {
    if let Some(w) = app.get_webview_window("main") {
        debug!(event = "ui.show", window = "main");
        if w.show().is_err() { warn!(event = "ui.show_failed", window = "main"); }
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}
