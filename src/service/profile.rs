//! One registered installation and profile per systemd user session.
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::local::{self, Runtime};
use super::management::{Empty, management_client::ManagementClient};
use crate::config::Paths;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const SERVICE: &str = "voicetype.service";
const SOCKET: &str = "voicetype.socket";
const MARKER: &str = "# Managed by Voice Type\n";
const SOCKET_UNIT: &str = "[Unit]
Description=Voice Type local speech
[Socket]
ListenStream=%t/voicetype/transcription-v2.sock
DirectoryMode=0700
SocketMode=0600
RemoveOnStop=yes
[Install]
WantedBy=sockets.target
";

#[derive(Clone, Serialize, Deserialize)]
struct Registration {
    executable: PathBuf,
    portable: Option<PathBuf>,
    data: PathBuf,
    id: String,
}

pub fn executable() -> Result<PathBuf> {
    let exe = std::env::current_exe()?.with_file_name("voicetyped");
    let stable = exe.parent().unwrap().parent().unwrap().join("app/voicetyped");
    Ok(if stable.canonicalize().is_ok_and(|p| p == exe) { stable } else { exe })
}

/// Installers take an exclusive flock on the release directory before
/// draining it. A desktop keeps this shared lock until the tray exits.
pub fn installation_lock() -> Result<File> {
    let exe = std::env::current_exe()?;
    let dir = File::open(exe.parent().unwrap())?;
    dir.try_lock_shared().context("Voice Type is updating. Try again after setup finishes.")?;
    Ok(dir)
}

fn config() -> Result<PathBuf> {
    Ok(std::env::var_os("VOICETYPE_USER_CONFIG_DIR")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or(PathBuf::from(std::env::var_os("HOME").context("HOME is required")?).join(".config")))
}

fn manifest() -> Result<PathBuf> {
    Ok(config()?.join("voicetype/local-apps.toml"))
}

fn read() -> Result<Option<Registration>> {
    match fs::read_to_string(manifest()?) {
        Ok(data) => Ok(Some(toml::from_str(&data)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Registration {
    fn owns(&self, paths: &Paths) -> Result<bool> {
        Ok(self.data == local::data_dir(paths)? && self.executable == executable()?)
    }

    fn unit(&self) -> Result<String> {
        fn quote(path: &Path) -> Result<String> {
            let path = path.to_str().context("Use UTF-8 paths to enable the speech service")?;
            ensure!(!path.contains(['\n', '\r', '\0']), "Invalid installation path");
            Ok(format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%")))
        }
        let mut command = format!(":{} --activated", quote(&self.executable)?);
        if let Some(root) = &self.portable {
            command.push(' ');
            command.push_str(&quote(root)?);
        }
        Ok(format!(
            "[Unit]\nDescription=Voice Type speech service\nRequires={SOCKET}\nAfter={SOCKET}\n[Service]\nExecStart={command}\nUMask=0077\nNoNewPrivileges=yes\n"
        ))
    }
}

pub fn registration_id(paths: &Paths) -> Result<Option<Vec<u8>>> {
    if let Some(reg) = read()?
        && reg.owns(paths)?
    {
        return Ok(Some(Uuid::parse_str(&reg.id)?.as_bytes().to_vec()));
    }
    Ok(None)
}

pub fn listening(paths: &Paths) -> Result<bool> {
    let runtime = Runtime::new(paths)?;
    Ok(local::check_socket(&runtime.public).is_ok() && systemctl(&["is-active", SOCKET]).is_ok())
}

fn needs_start(properties: &str) -> Result<bool> {
    let enabled = properties.lines().any(|v| v == "UnitFileState=enabled");
    let active = properties.lines().find_map(|v| v.strip_prefix("ActiveState="));
    match (enabled, active) {
        (true, Some("inactive" | "activating")) => Ok(true),
        (true, Some("active")) => Ok(false),
        _ => bail!("Check systemctl --user status voicetype.socket. Run voicetype sharing on to repair."),
    }
}

/// Called under the desktop connection deadline. Healthy connections never run systemctl.
pub async fn connect(paths: &Paths) -> Result<(Vec<u8>, Runtime, tonic::transport::Channel)> {
    let id = registration_id(paths)?.context("Register this installation with voicetype sharing on.")?;
    let runtime = Runtime::new(paths)?;
    if let Ok(channel) = local::connect(&runtime.public).await {
        return Ok((id, runtime, channel));
    }
    let _operation = operation_lock(paths)?;
    ensure!(registration_id(paths)?.as_ref() == Some(&id), "Speech profile changed. Retry.");
    let run = |args: &[&str]| -> Result<_> {
        let mut cmd = tokio::process::Command::new("systemctl");
        cmd.kill_on_drop(true).env("XDG_CONFIG_HOME", config()?).args(["--user", "--no-ask-password"]).args(args);
        Ok(cmd)
    };
    let state = run(&["show", SOCKET, "-p", "UnitFileState", "-p", "ActiveState"])?
        .output()
        .await
        .context("Speech requires a systemd user session.")?;
    ensure!(state.status.success(), "Check your systemd user session and voicetype.socket.");
    if needs_start(&String::from_utf8_lossy(&state.stdout))? {
        ensure!(run(&["start", SOCKET])?.output().await?.status.success(), "Could not start voicetype.socket. Run voicetype doctor.");
    }
    let channel = local::connect(&runtime.public).await.context("Speech listener unavailable. Run voicetype sharing on to repair.")?;
    Ok((id, runtime, channel))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let mut cmd = Command::new("systemctl");
    cmd.env("XDG_CONFIG_HOME", config()?).args(["--user", "--no-ask-password"]).args(args);
    let status = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    ensure!(status.success(), "Could not update the speech service. Check systemctl --user status voicetype.socket.");
    Ok(())
}

fn managed() -> bool {
    std::env::var_os("XDG_RUNTIME_DIR").is_some() && systemctl(&["show-environment"]).is_ok()
}

pub fn operation_lock(paths: &Paths) -> Result<File> {
    let lock = File::create(Runtime::new(paths)?.root.join("profile.lock"))?;
    lock.try_lock().context("The speech service is changing. Try again shortly.")?;
    Ok(lock)
}

fn apply(registration: Option<&Registration>) -> Result<()> {
    let units = config()?.join("systemd/user");
    let file = manifest()?;
    let socket = units.join(SOCKET);
    let service = units.join(SERVICE);
    if let Some(reg) = registration {
        let unit = reg.unit()?;
        fs::create_dir_all(&units)?;
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(&service, format!("{MARKER}{unit}"))?;
        fs::write(&socket, format!("{MARKER}{SOCKET_UNIT}"))?;
        let temp = file.with_extension("tmp");
        fs::write(&temp, toml::to_string(reg)?)?;
        fs::rename(temp, file)?;
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", SOCKET])?;
    } else {
        for path in [service, socket, file] {
            if path.try_exists()? {
                fs::remove_file(path)?;
            }
        }
        systemctl(&["daemon-reload"])?;
    }
    Ok(())
}

fn drain_data(data: &Path) -> Result<File> {
    let file = File::create(data.join("engine.lock"))?;
    if file.try_lock().is_ok() {
        return Ok(file);
    }
    let path = Runtime::for_data(data)?.management;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut client = ManagementClient::new(local::connect(&path).await?);
            client.drain(Empty {}).await.context("Finish current dictations and retry")?;
            Ok::<_, anyhow::Error>(())
        })
        .await?
    })?;
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while file.try_lock().is_err() {
        ensure!(std::time::Instant::now() < deadline, "Service still stopping. Retry shortly.");
        std::thread::sleep(Duration::from_millis(40));
    }
    Ok(file)
}

pub fn drain(paths: &Paths) -> Result<File> {
    drain_data(&local::data_dir(paths)?)
}

/// Called from a blocking CLI or a desktop blocking task.
pub fn set(paths: &Paths, enable: bool, switch: bool) -> Result<()> {
    let _operation = operation_lock(paths)?;
    let old = read()?;
    let ours = old.as_ref().map(|r| r.owns(paths)).transpose()?.unwrap_or(false);
    if !enable && !ours {
        fs::create_dir_all(paths.settings.parent().unwrap())?;
        fs::write(paths.settings.with_file_name("private"), "")?;
        return Ok(());
    }
    ensure!(!enable || crate::provision::configured(paths), "Complete speech setup before enabling the speech service.");
    ensure!(managed(), "Dictation requires a systemd user session.");
    ensure!(ours || old.is_none() || switch, "Another profile is registered. Run voicetype sharing switch to replace it.");
    let units = config()?.join("systemd/user");
    for name in [SOCKET, SERVICE] {
        let path = units.join(name);
        if path.symlink_metadata().is_ok() {
            ensure!(
                old.is_some() && path.symlink_metadata()?.is_file() && fs::read_to_string(path)?.starts_with(MARKER),
                "A different installation owns {name}. Check your user units."
            );
        }
    }
    let data = local::data_dir(paths)?;
    let new = enable.then_some(Registration {
        executable: executable()?,
        portable: paths.portable.clone(),
        data: data.clone(),
        id: if ours { old.as_ref().unwrap().id.clone() } else { Uuid::new_v4().to_string() },
    });
    if let Some(reg) = &new {
        reg.unit()?;
        ensure!(reg.executable.is_file(), "Reinstall the speech service.");
    }
    let _current = drain_data(&data)?;
    let _previous = old.as_ref().filter(|r| r.data != data && r.data.is_dir()).map(|r| drain_data(&r.data)).transpose()?;
    if old.is_some() && (units.join(SOCKET).try_exists()? || systemctl(&["is-active", SOCKET]).is_ok()) {
        systemctl(&["disable", "--now", SOCKET])?;
    }
    drop(_previous);
    drop(_current);
    if enable && old.is_some() {
        // Explicit repair can clear the activation rate limit once.
        let _ = systemctl(&["reset-failed", SOCKET, SERVICE]);
    }
    if let Err(e) = apply(new.as_ref()) {
        let _ = systemctl(&["disable", "--now", SOCKET]);
        if apply(old.as_ref()).is_err() {
            bail!("Could not restore the speech service. Run voicetype sharing on to repair.");
        }
        return Err(e);
    }
    let opt_out = paths.settings.with_file_name("private");
    if enable {
        if opt_out.try_exists()? {
            fs::remove_file(opt_out)?;
        }
    } else {
        fs::write(opt_out, "")?;
    }
    Ok(())
}

pub fn refresh(paths: &Paths) -> Result<()> {
    // The executable path is stable across upgrades. Preserve the user's unit state.
    if registration_id(paths)?.is_some() && managed() {
        let _operation = operation_lock(paths)?;
        let socket = config()?.join("systemd/user").join(SOCKET);
        let unit = fs::read_to_string(&socket)?;
        let expected = format!("{MARKER}{SOCKET_UNIT}");
        if unit != expected {
            ensure!(socket.symlink_metadata()?.is_file() && unit.starts_with(MARKER), "Unmanaged speech socket");
            let idle = drain(paths)?;
            let temp = socket.with_extension(uuid::Uuid::new_v4().to_string());
            fs::write(&temp, expected)?;
            fs::rename(&temp, &socket)?;
            systemctl(&["daemon-reload"])?;
            drop(idle);
            systemctl(&["try-restart", SOCKET])?;
        } else {
            systemctl(&["daemon-reload"])?;
        }
    }
    Ok(())
}

pub fn after_setup(paths: &Paths) -> Result<()> {
    if paths.portable.is_none() && !paths.settings.with_file_name("private").exists() && read()?.is_none() {
        set(paths, true, false)?;
    } else {
        refresh(paths)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::needs_start;

    #[test]
    fn only_recover_enabled_sockets() {
        for state in ["inactive", "activating"] {
            assert!(needs_start(&format!("ActiveState={state}\nUnitFileState=enabled\n")).unwrap());
        }
        assert!(!needs_start("UnitFileState=enabled\nActiveState=active").unwrap());
        for state in ["disabled", "masked", "not-found"] {
            assert!(needs_start(&format!("UnitFileState={state}\nActiveState=inactive")).is_err());
        }
        assert!(needs_start("UnitFileState=enabled\nActiveState=failed").is_err());
        assert!(needs_start("").is_err());
    }
}
