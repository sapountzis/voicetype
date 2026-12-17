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
voicetype doctor                  Verify the runtime and model checksums
voicetype repair                  Replace damaged or missing model files
voicetype sharing                 Show the Local apps registration
voicetype sharing on|off          Register this profile or make it private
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
            let _guard = profile::operation_lock(&paths)?;
            let _idle = profile::drain(&paths)?;
            return Ok(true);
        }
        "--refresh" => {
            if profile::registration_id(&paths)?.is_some() && profile::managed() {
                profile::set(&paths, true, false)?;
            }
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
                println!("Local apps · {}", if registered { "registered" } else { "private" });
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
    if command == "doctor" && profile::registration_id(&paths)?.is_some() && profile::advertised(&paths)?.is_none() {
        report.issues.push("Local apps is registered but unavailable. Run voicetype sharing on in a systemd user session.".into());
        report.status = "error";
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
    let report = provision::setup(&paths, &options, yes, &CancellationToken::new(), |p| {
        if io::stderr().is_terminal() {
            eprint!("\r{} · {:.0}%   ", p.stage, p.done as f64 * 100. / p.total as f64);
        }
    })?;
    if io::stderr().is_terminal() {
        eprintln!();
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
