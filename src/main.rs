use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use anyhow::{Result, bail, ensure};
use tokio_util::sync::CancellationToken;
use voicetype::config::Paths;
use voicetype::provision::{self, Backend, Options, Report};
use voicetype::service::profile;

const HELP: &str = "Voice Type — offline dictation for Linux

voicetype                         Launch the desktop app
voicetype setup [--dry-run]       Prepare and verify offline speech recognition
voicetype doctor [--probe]        Check files and listener. --probe activates and checks the API
voicetype repair                  Replace damaged or missing model files
voicetype sharing                 Show the speech service registration
voicetype sharing on|off          Enable or stop dictation for this profile
voicetype sharing switch          Explicitly replace another registered profile
voicetype models list             Show the model files and their location

--portable DIR    Keep data in this folder
--models-dir DIR  Use an existing or new model collection
--backend MODE    auto (default), cpu or vulkan
--non-interactive Never prompt or launch the desktop
--yes             Allow model downloads
--json            Write machine-readable output to stdout";

fn print_report(report: &Report, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(report)?);
    } else {
        println!("Voice Type · {} · {} · {}", report.status, report.mode, report.backend.name());
        if let (Some(installed), Some(registered), Some(listening)) = (report.installed, report.registered, report.listening) {
            println!("Service installed {installed} · Registered {registered} · Listening {listening} · Models verified {}", report.verified);
            if let Some(ready) = report.api_ready { println!("API and profile ready {ready}"); }
        }
        for file in &report.files {
            println!("{}", file.display());
        }
        println!("Download: {:.2} GB · Desktop: {}", report.download_bytes as f64 / 1e9, report.desktop_session);
        for issue in &report.issues {
            eprintln!("{issue}");
        }
    }
    Ok(())
}

fn run(json: bool) -> Result<bool> {
    let mut args = std::env::args().skip(1);
    let mut command = None;
    let mut portable = None;
    let mut models = None;
    let mut backend = None;
    let mut yes = false;
    let mut unattended = json || !io::stdin().is_terminal();
    let mut probe = false;
    let mut dry_run = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| anyhow::anyhow!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(true);
            }
            "--version" => {
                println!("voicetype {}", env!("CARGO_PKG_VERSION"));
                return Ok(true);
            }
            "--portable" => portable = Some(PathBuf::from(value()?)),
            "--models-dir" => models = Some(std::path::absolute(value()?)?),
            "--backend" => {
                backend = Some(match value()?.as_str() {
                    "auto" => Backend::Auto,
                    "cpu" => Backend::Cpu,
                    "vulkan" => Backend::Vulkan,
                    _ => bail!("Choose auto, cpu or vulkan"),
                })
            }
            "--probe" if command.as_deref() == Some("doctor") => probe = true,
            "--dry-run" => dry_run = true,
            "--yes" | "-y" => yes = true,
            "--non-interactive" => unattended = true,
            "--json" => (),
            "setup" | "doctor" | "repair" if command.is_none() => command = Some(arg),
            "sharing" if command.is_none() => command = Some("status".into()),
            "on" | "off" | "switch" if command.as_deref() == Some("status") => command = Some(arg),
            "--drain" | "--refresh" if command.is_none() => command = Some(arg),
            "models" if command.is_none() && value()? == "list" => command = Some(arg),
            _ => bail!("Unknown argument {arg}. See voicetype --help"),
        }
    }
    let launch = portable.is_some() && std::env::args().len() == 3;
    let paths = Paths::resolve(portable)?;
    let Some(command) = command else {
        ensure!(launch || std::env::args().len() == 1, "Choose setup, repair, doctor or models list");
        let code = voicetype::app::run(paths)?;
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(true);
    };
    match command.as_str() {
        "--drain" => {
            let _guard = std::env::var_os("XDG_RUNTIME_DIR").map(|_| profile::operation_lock(&paths)).transpose()?;
            let _idle = profile::drain(&paths)?;
            return Ok(true);
        }
        "--refresh" => {
            profile::refresh(&paths)?;
            return Ok(true);
        }
        "status" | "on" | "off" | "switch" => {
            if command != "status" {
                profile::set(&paths, command != "off", command == "switch")?;
            }
            let registered = profile::registration_id(&paths)?.is_some();
            if json {
                println!("{}", serde_json::json!({"registered":registered}));
            } else {
                println!("Speech service · {}", if registered { "registered" } else { "unregistered" });
            }
            return Ok(true);
        }
        "doctor" | "models" | "setup" | "repair" => {}
        _ => bail!("Choose voicetype sharing on, off or switch"),
    }
    let mut options = Options::load(&paths)?;
    if let Some(dir) = models {
        options.models_dir = Some(dir);
    }
    if let Some(mode) = backend {
        options.backend = mode;
    }
    let verify = match command.as_str() {
        "doctor" => true,
        "models" => false,
        _ => dry_run || !yes,
    };
    let mut report = provision::inspect(&paths, &options, verify)?;
    if command == "doctor" {
        report.installed = Some(profile::executable()?.is_file());
        report.registered = Some(profile::registration_id(&paths)?.is_some());
        report.listening = Some(profile::listening(&paths).unwrap_or(false));
        if report.registered == Some(false) {
            report.issues.push("Profile unregistered. Run voicetype sharing on or explicitly switch with voicetype sharing switch.".into());
        } else if report.listening == Some(false) {
            report.issues.push("Check your systemd user session and voicetype.socket. Run voicetype sharing on to repair.".into());
        } else if probe {
            let client = voicetype::desktop::Desktop::new(paths.clone());
            let check = tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(client.ready());
            report.api_ready = Some(check.is_ok());
            if let Err(e) = check {
                report.issues.push(format!("Speech service probe failed. {e:#}"));
            }
        }
        if !report.issues.is_empty() { report.status = "error"; }
    }
    if dry_run || command == "doctor" || command == "models" || !report.issues.is_empty() {
        print_report(&report, json)?;
        return Ok(report.issues.is_empty() && (command != "doctor" || report.verified));
    }
    if !yes && report.download_bytes > 0 {
        ensure!(!unattended, "{} bytes to download. Pass --yes to allow downloads.", report.download_bytes);
        eprint!("Download {:.2} GB to {}? [y/N] ", report.download_bytes as f64 / 1e9, report.models_dir.display());
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        ensure!(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"), "Setup cancelled");
        yes = true;
    }
    let mut report = provision::setup(&paths, &options, yes, &CancellationToken::new(), |p| {
        if io::stderr().is_terminal() {
            eprint!("\r{} · {:.0}%   ", p.stage, p.done as f64 * 100. / p.total as f64);
        }
    })?;
    if io::stderr().is_terminal() {
        eprintln!();
    }
    if profile::registration_id(&paths)?.is_none() {
        report.status = "unregistered";
        eprintln!("Speech files prepared. Open Voice Type or run voicetype sharing on to enable dictation.");
    } else if !profile::listening(&paths).unwrap_or(false) {
        report.status = "unavailable";
        eprintln!("Speech files prepared. Check voicetype.socket in your systemd user session.");
    }
    print_report(&report, json)?;
    Ok(true)
}

fn main() {
    let json = std::env::args().any(|a| a == "--json");
    match run(json) {
        Ok(true) => (),
        Ok(false) => std::process::exit(1),
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"status":"error","issues":[format!("{e:#}")]}));
            } else {
                eprintln!("voicetype: {e:#}");
            }
            std::process::exit(1);
        }
    }
}
