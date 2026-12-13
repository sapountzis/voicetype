use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Matches inference/serve.sh.
pub const SERVER: &str = "127.0.0.1:8090";

#[derive(Debug, Clone)]
pub struct Paths {
    pub portable: Option<PathBuf>,
    pub resources: PathBuf,
    pub state: PathBuf,
    pub settings: PathBuf,
    pub vocabulary: PathBuf,
    pub history: PathBuf,
    pub last_recording: PathBuf,
    pub logs: PathBuf,
    pub tray: PathBuf,
    pub models: PathBuf,
    pub cache: PathBuf,
}

impl Paths {
    pub fn resolve(portable: Option<PathBuf>) -> anyhow::Result<Self> {
        let exe = std::env::current_exe()?;
        let bin = exe.parent().unwrap();
        let portable = portable.or_else(|| std::env::var_os("VOICETYPE_ROOT").map(PathBuf::from)).map(std::path::absolute).transpose()?;
        let (config, data, state, models, cache) = if let Some(root) = &portable {
            let state = root.join("state");
            (state.clone(), state.clone(), state, root.join("inference/models"), root.join("inference/cache"))
        } else {
            let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME is required"))?);
            let xdg = |name, default: &str| {
                std::env::var_os(name)
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .unwrap_or_else(|| home.join(default))
                    .join("voicetype")
            };
            let data = xdg("XDG_DATA_HOME", ".local/share");
            let models = data.join("models");
            (xdg("XDG_CONFIG_HOME", ".config"), data, xdg("XDG_STATE_HOME", ".local/state"), models, xdg("XDG_CACHE_HOME", ".cache"))
        };
        // Packaged resources travel with the executable. Source builds keep them in the checkout.
        let resources =
            if bin.join("runtime.sha256").is_file() { bin.to_owned() } else { portable.clone().unwrap_or_else(|| bin.to_owned()) };
        Ok(Self {
            portable,
            resources,
            models,
            cache,
            settings: config.join("settings.toml"),
            vocabulary: config.join("vocabulary.txt"),
            history: data.join("history.db"),
            last_recording: state.join("last.wav"),
            logs: state.join("logs"),
            tray: state.join("tray"),
            state,
        })
    }

    pub fn launcher(&self) -> anyhow::Result<PathBuf> {
        if let Some(root) = &self.portable {
            return Ok(root.join("run.sh"));
        }
        let exe = std::env::current_exe()?;
        let stable = self.resources.parent().unwrap().join("app/voicetype");
        if stable.canonicalize().is_ok_and(|resolved| resolved == exe) {
            return Ok(stable);
        }
        Ok(exe)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub hotkey: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { hotkey: "Ctrl+Space".into() }
    }
}

impl Settings {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        std::fs::write(path, toml::to_string(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let s = Settings::load(Path::new("/nonexistent/settings.toml")).unwrap();
        assert_eq!(s.hotkey, "Ctrl+Space");
    }

    #[test]
    fn save_then_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        Settings { hotkey: "Ctrl+Alt+D".into() }.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap().hotkey, "Ctrl+Alt+D");
    }

    #[test]
    fn a_broken_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "hotkey = [").unwrap();
        assert!(Settings::load(&path).is_err());
    }

    #[test]
    fn paths_live_under_the_root() {
        let p = Paths::resolve(Some("/x/voicetype".into())).unwrap();
        assert_eq!(p.settings, Path::new("/x/voicetype/state/settings.toml"));
        assert_eq!(p.models, Path::new("/x/voicetype/inference/models"));
    }
}
