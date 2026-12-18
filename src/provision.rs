//! Shared by the terminal installer and the first-launch window.
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::config::Paths;

const REPO: &str = "ggml-org/Qwen3-ASR-1.7B-GGUF";
const REVISION: &str = "3b2c29585c2180452ccb14d3b6b58127f352400d";
pub const ONNX: &str = "vendor/onnxruntime/libonnxruntime.so.1.22.0";
pub const SILERO: &str = "vendor/silero/silero_vad-6.3.onnx";

struct ModelFile {
    name: &'static str,
    bytes: u64,
    sha: &'static str,
}

const FILES: [ModelFile; 2] = [
    ModelFile {
        name: "Qwen3-ASR-1.7B-Q8_0.gguf",
        bytes: 2165035232,
        sha: "cd5f5ce9d7c9c03ff47d54d7f2726e63a39e61e3001640c5d08b6e4d3aed1e6d",
    },
    ModelFile {
        name: "mmproj-Qwen3-ASR-1.7B-Q8_0.gguf",
        bytes: 355709376,
        sha: "24eaf9a96fa94fe36ed0c1de68d44cccdb3f2229ee614e5b1b5bab951bc37883",
    },
];

#[derive(Default, Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Auto,
    Cpu,
    Vulkan,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Vulkan => "vulkan",
        }
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub backend: Backend,
    pub models_dir: Option<PathBuf>,
}

impl Options {
    pub fn load(paths: &Paths) -> Result<Self> {
        match fs::read_to_string(paths.settings.with_file_name("runtime.toml")) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn models(&self, paths: &Paths) -> PathBuf {
        self.models_dir.clone().unwrap_or_else(|| paths.models.clone())
    }
}

#[derive(Serialize, Clone)]
pub struct Report {
    pub status: &'static str,
    pub mode: &'static str,
    pub backend: Backend,
    pub models_dir: PathBuf,
    pub files: Vec<PathBuf>,
    pub download_bytes: u64,
    pub free_bytes: Option<u64>,
    pub verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registered: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listening: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_ready: Option<bool>,
    pub desktop_session: &'static str,
    pub issues: Vec<String>,
}

fn available(path: &Path) -> Option<u64> {
    let dir = path.ancestors().find(|p| p.is_dir())?;
    let out = Command::new("df").args(["-B1", "--output=avail"]).arg(dir).output().ok()?;
    std::str::from_utf8(&out.stdout).ok()?.lines().last()?.trim().parse().ok()
}

fn matches_hash(path: &Path, hash: &str) -> Result<bool> {
    let output = Command::new("sha256sum").stdin(File::open(path)?).output().context("install coreutils for sha256sum")?;
    ensure!(output.status.success(), "could not read {}", path.display());
    Ok(output.stdout.starts_with(hash.as_bytes()))
}

fn check_runtime(paths: &Paths, verify: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let daemon = std::env::current_exe()?.with_file_name("voicetyped");
    ensure!(daemon.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0),
        "Missing speech service. Reinstall Voice Type or run ./setup in the source checkout.");
    for name in [ONNX, SILERO, "inference/serve.sh"] {
        ensure!(paths.resources.join(name).is_file(), "Missing {name}. Reinstall Voice Type or run ./setup in the source checkout.");
    }
    if verify && (paths.portable.is_none() || paths.resources.join("runtime.sha256").exists()) {
        let output = Command::new("sha256sum").current_dir(&paths.resources).args(["--check", "--quiet", "runtime.sha256"]).output()?;
        ensure!(output.status.success(), "Damaged runtime. Reinstall Voice Type. {}", String::from_utf8_lossy(&output.stdout));
    }
    Ok(())
}

pub(crate) fn select_backend(paths: &Paths, requested: Backend) -> Result<Backend> {
    let probe = |backend: Backend| {
        let server = paths.resources.join("inference/vendor").join(backend.name()).join("llama-server");
        Command::new(server).arg("--list-devices").env("XDG_CACHE_HOME", &paths.cache).env("MESA_SHADER_CACHE_DISABLE", "true").output()
    };
    if requested != Backend::Cpu {
        let gpu = probe(Backend::Vulkan).is_ok_and(|out| {
            out.status.success()
                && String::from_utf8_lossy(&out.stdout).lines().any(|line| {
                    let name = line.to_lowercase();
                    name.contains("vulkan") && !name.contains("llvmpipe") && !name.contains("lavapipe")
                })
        });
        if gpu {
            return Ok(Backend::Vulkan);
        }
        ensure!(requested == Backend::Auto, "No usable Vulkan GPU found. Choose Automatic or CPU.");
    }
    let cpu = probe(Backend::Cpu).context("CPU engine unavailable. Reinstall Voice Type or run ./setup.")?;
    ensure!(cpu.status.success(), "CPU engine failed: {}", String::from_utf8_lossy(&cpu.stderr));
    Ok(Backend::Cpu)
}

/// Discovery must not start a GPU probe, hash gigabytes or provision anything.
pub fn configured(paths: &Paths) -> bool {
    let Ok(options) = Options::load(paths) else { return false };
    let models = options.models(paths).join("asr").join(REPO);
    check_runtime(paths, false).is_ok() && FILES.iter().all(|model|
        models.join(model.name).metadata().is_ok_and(|m| m.is_file() && m.len() == model.bytes))
}

pub fn inspect(paths: &Paths, options: &Options, verify: bool) -> Result<Report> {
    let models_dir = options.models(paths);
    ensure!(models_dir.is_absolute(), "Choose an absolute model directory");
    let mut issues = Vec::new();
    if let Err(e) = check_runtime(paths, verify) {
        issues.push(format!("{e:#}"));
    }
    let backend = select_backend(paths, options.backend).unwrap_or_else(|e| {
        issues.push(format!("{e:#}"));
        options.backend
    });
    let mut files = Vec::new();
    let mut download_bytes = 0;
    for model in &FILES {
        let file = models_dir.join("asr").join(REPO).join(model.name);
        if !file.metadata().is_ok_and(|m| m.len() == model.bytes) || (verify && !matches_hash(&file, model.sha)?) {
            download_bytes += model.bytes;
        }
        files.push(file);
    }
    let free_bytes = available(&models_dir);
    let status = if !issues.is_empty() {
        "error"
    } else if download_bytes > 0 {
        "incomplete"
    } else {
        "ready"
    };
    let desktop_session = if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland") {
        "wayland"
    } else if std::env::var_os("DISPLAY").is_some() {
        "x11"
    } else {
        "unavailable"
    };
    Ok(Report {
        status,
        backend,
        models_dir,
        files,
        download_bytes,
        free_bytes,
        issues,
        desktop_session,
        installed: None,
        registered: None,
        listening: None,
        api_ready: None,
        verified: verify && status == "ready",
        mode: if paths.portable.is_some() { "portable" } else { "standard" },
    })
}

#[derive(Clone, Serialize)]
pub struct Progress {
    pub stage: &'static str,
    pub done: u64,
    pub total: u64,
}

fn download(
    model: &ModelFile,
    file: &Path,
    cancel: &CancellationToken,
    progress: &impl Fn(Progress),
    offset: u64,
    total: u64,
) -> Result<()> {
    let part = file.with_added_extension("part");
    ensure!(!part.is_symlink(), "Unexpected symlink {}", part.display());
    let size = || part.metadata().map_or(0, |m| m.len());
    if size() > model.bytes {
        fs::remove_file(&part)?;
    }
    if size() < model.bytes {
        let url = format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{}", model.name);
        let mut child = Command::new("curl")
            .args([
                "-q",
                "-fsSL",
                "--proto",
                "=https",
                "--retry",
                "3",
                "--connect-timeout",
                "20",
                "--speed-limit",
                "1",
                "--speed-time",
                "60",
                "-C",
                "-",
                "-o",
            ])
            .arg(&part)
            .arg(url)
            .stdin(Stdio::null())
            .spawn()
            .context("install curl to download speech files")?;
        loop {
            if cancel.is_cancelled() {
                let _ = child.kill();
                child.wait()?;
                bail!("Download paused. Resume when ready.");
            }
            if let Some(status) = child.try_wait()? {
                if status.code() == Some(33) && part.exists() {
                    fs::remove_file(&part)?;
                }
                ensure!(status.success(), "Download failed ({status}). Check your connection and retry.");
                break;
            }
            progress(Progress { stage: "Downloading", done: offset + size(), total });
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    progress(Progress { stage: "Verifying", done: offset + model.bytes, total });
    if size() != model.bytes || !matches_hash(&part, model.sha)? {
        fs::remove_file(&part)?;
        bail!("Checksum mismatch for {}. Retry to download a fresh copy.", model.name);
    }
    fs::rename(part, file)?;
    Ok(())
}

pub fn setup(
    paths: &Paths,
    options: &Options,
    allow_download: bool,
    cancel: &CancellationToken,
    progress: impl Fn(Progress),
) -> Result<Report> {
    use crate::service::profile;
    let report = {
        let _operation = profile::operation_lock(paths)?;
        let _engine = profile::drain(paths)?;
        prepare(paths, options, allow_download, cancel, progress)?
    };
    profile::after_setup(paths)?;
    Ok(report)
}

fn prepare(
    paths: &Paths,
    options: &Options,
    allow_download: bool,
    cancel: &CancellationToken,
    progress: impl Fn(Progress),
) -> Result<Report> {
    let models = options.models(paths);
    ensure!(models.is_absolute(), "Choose an absolute model directory");
    let dir = models.join("asr").join(REPO);
    fs::create_dir_all(&dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    let lock = File::open(&dir)?;
    lock.try_lock().context("Another setup is using this model folder")?;
    let total = FILES.iter().map(|f| f.bytes).sum();
    progress(Progress { stage: "Checking files", done: 0, total });
    let mut report = inspect(paths, options, false)?;
    ensure!(report.issues.is_empty(), "{}", report.issues.join("\n"));
    check_runtime(paths, true)?;
    let mut done = 0;
    for (model, file) in FILES.iter().zip(&report.files) {
        ensure!(!cancel.is_cancelled(), "Setup paused");
        if !file.metadata().is_ok_and(|m| m.len() == model.bytes) || !matches_hash(file, model.sha)? {
            ensure!(allow_download, "Model download requires --yes");
            let partial = file.with_added_extension("part").metadata().map_or(0, |m| m.len());
            ensure!(
                !available(&dir).is_some_and(|free| free < model.bytes.saturating_sub(partial)),
                "Insufficient disk space in {}",
                dir.display()
            );
            download(model, file, cancel, &progress, done, total)?;
        }
        done += model.bytes;
    }
    let config = paths.settings.with_file_name("runtime.toml");
    fs::create_dir_all(config.parent().unwrap())?;
    let tmp = config.with_added_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, toml::to_string(options)?)?;
    fs::rename(tmp, config)?;
    report.status = "ready";
    report.verified = true;
    report.download_bytes = 0;
    report.free_bytes = available(&dir);
    Ok(report)
}
