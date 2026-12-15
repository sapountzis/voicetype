use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent, Wry};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{Level, error, info};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::{fmt, prelude::*};

use crate::asr::Asr;
use crate::audio::{LastRecording, Microphone, recording_sound};
use crate::autostart::Autostart;
use crate::config::{Paths, Settings};
use crate::dictation::ports::{Command, Notice, Phase, Voice};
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

pub fn run(paths: Paths) -> anyhow::Result<()> {
    let report = provision::inspect(&paths, &Options::load(&paths)?, false)?;
    std::fs::create_dir_all(&paths.logs)?;
    let (log, _log_guard) = tracing_appender::non_blocking(tracing_appender::rolling::never(&paths.logs, "voicetype.log"));
    // our lines at info, other crates (ort, tao, webkit glue) only at warn
    let filter = Targets::new().with_target("voicetype", Level::INFO).with_default(Level::WARN);
    tracing_subscriber::registry().with(fmt::layer().with_writer(log).with_ansi(false)).with(filter).init();
    info!("voicetype starting");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| open_main(app)))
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
                setup(app.handle(), paths.clone(), report)?;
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
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())?;

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            app.state::<Mutex<CancellationToken>>().lock().unwrap().cancel();
            let Some(server) = app.try_state::<ServerTask>() else { return };
            server.shutdown.cancel();
            if let Some(task) = server.task.lock().unwrap().take() {
                let _ = tauri::async_runtime::block_on(task);
            }
            info!("voicetype stopped");
        }
    });
    Ok(())
}

#[tauri::command]
fn setup_info(app: AppHandle<Wry>, paths: tauri::State<Paths>) -> Result<Option<(Report, Options, bool)>, String> {
    use cpal::traits::HostTrait;
    if app.try_state::<ServerTask>().is_some() { return Ok(None); }
    let options = Options::load(&paths).map_err(|e| e.to_string())?;
    let report = provision::inspect(&paths, &options, false).map_err(|e| e.to_string())?;
    let mic = cpal::default_host().default_input_device().is_some();
    Ok(Some((report, options, mic)))
}

#[tauri::command]
async fn prepare_speech(app: AppHandle<Wry>, options: Options) -> Result<(), String> {
    if app.try_state::<ServerTask>().is_some() { return Err("Already running".into()); }
    let cancel = CancellationToken::new();
    *app.state::<Mutex<CancellationToken>>().lock().unwrap() = cancel.clone();
    tauri::async_runtime::spawn_blocking(move || {
        provision::prepare(&app.state::<Paths>(), &options, true, &cancel, |progress| {
            let _ = app.emit_to("main", "setup-progress", progress);
        }).map(|_| ()).map_err(|e| format!("{e:#}"))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn pause_setup(app: AppHandle<Wry>) {
    app.state::<Mutex<CancellationToken>>().lock().unwrap().cancel();
}

#[tauri::command]
fn start_desktop(app: AppHandle<Wry>, paths: tauri::State<Paths>) -> Result<(), String> {
    if app.try_state::<ServerTask>().is_some() { return Ok(()); }
    let options = Options::load(&paths).map_err(|e| e.to_string())?;
    let report = provision::inspect(&paths, &options, false).map_err(|e| e.to_string())?;
    if report.status != "ready" { return Err("Setup is incomplete".into()); }
    setup(&app, paths.inner().clone(), report).map_err(|e| format!("{e:#}"))
}

fn setup(app: &AppHandle<Wry>, paths: Paths, report: Report) -> anyhow::Result<()> {
    std::fs::create_dir_all(paths.settings.parent().unwrap())?;
    std::fs::create_dir_all(paths.history.parent().unwrap())?;
    std::fs::create_dir_all(&paths.tray)?;
    let vad = segmenter::silero(&paths.resources.join(ONNX), &paths.resources.join(SILERO))?;
    let history = Arc::new(Mutex::new(History::open(&paths.history)?));
    {
        let app = app.clone();
        history.lock().unwrap().on_change(move || {
            let _ = app.emit_to("main", "history-changed", ());
        });
    }

    let address = std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.to_string();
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
        error!(error = %e, "settings.toml unreadable, using defaults");
        Settings::default()
    });
    let keys = GlobalKeys::connect(None, {
        let commands = commands.clone();
        move |key| {
            let command = match key {
                hotkeys::Action::Dictation => Command::Toggle,
                hotkeys::Action::Cancel => Command::Cancel,
            };
            let _ = commands.send(command);
        }
    })?;
    let hotkey_error = hotkeys::register(&keys, &settings.hotkey).err();
    app.manage(AppState {
        commands: commands.clone(),
        phase: phase.clone(),
        history,
        autostart: Autostart::new(&paths.launcher()?)?,
        settings: Mutex::new(settings),
        hotkey_error: Mutex::new(hotkey_error),
        keys,
        paths: paths.clone(),
    });

    indicator::create(app)?;
    let tray = Tray::create(app, &paths.tray, {
        let commands = commands.clone();
        move |app, action| match action {
            Action::Open => open_main(app),
            Action::Retry => {
                let _ = commands.send(Command::Retry);
            }
            Action::RestartServer => {
                let _ = commands.send(Command::RestartServer);
            }
            Action::Quit => {
                let _ = app.save_window_state(StateFlags::SIZE);
                app.exit(0);
            }
        }
    })?;

    tauri::async_runtime::spawn(controller.run());
    tauri::async_runtime::spawn(forward(app.clone(), tray, notices, phase, voice));

    let shutdown = CancellationToken::new();
    let task = tauri::async_runtime::spawn(supervise(
        Server {
            script: paths.resources.join("inference/serve.sh"),
            models: report.models_dir,
            cache: paths.cache.clone(),
            backend: report.backend,
            fallback: report.backend == Backend::Vulkan && Options::load(&paths)?.backend == Backend::Auto,
            address,
            log: paths.logs.join("server.log"),
            load_timeout: SERVER_LOAD_TIMEOUT,
            poll: Duration::from_millis(500),
        },
        server,
        commands,
        shutdown.clone(),
    ));
    app.manage(ServerTask { shutdown, task: Mutex::new(Some(task)) });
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
    loop {
        tokio::select! {
            biased;
            Some(notice) = notices.recv() => {
                indicator::show(&app);
                let _ = app.emit_to(indicator::LABEL, "notice", &notice);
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
                let _ = app.emit("phase", p);
            }
            Ok(()) = voice.changed() => {
                tokio::time::sleep_until((last_voice + VOICE_INTERVAL).into()).await;
                last_voice = Instant::now();
                let v = *voice.borrow_and_update();
                let _ = app.emit_to(indicator::LABEL, "voice", v);
            }
            else => break,
        }
    }
}

fn open_main(app: &AppHandle<Wry>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}
