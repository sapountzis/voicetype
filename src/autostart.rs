//! Start at login: $HOME/.config/autostart/voicetype.desktop, which waits for run.sh to be reachable, since
//! the project may be on a drive mounted after login, and then starts it. The file's existence is the setting.

use std::path::Path;

use auto_launch::{AutoLaunch, AutoLaunchBuilder, LinuxLaunchMode};

pub struct Autostart(AutoLaunch, bool);

impl Autostart {
    pub fn new(run_sh: &Path) -> anyhow::Result<Self> {
        let launch = AutoLaunchBuilder::new()
            .set_app_name("voicetype")
            .set_app_path("/bin/sh")
            .set_args(&["-c", &format!("\"{}\"", wait_then_run(run_sh))])
            .set_linux_launch_mode(LinuxLaunchMode::XdgAutostart)
            .build()?;
        let safe = !run_sh.to_string_lossy().contains(['\'', '"', '$', '`', '\\', '%', '\n', '\r']);
        Ok(Autostart(launch, safe))
    }

    pub fn is_on(&self) -> anyhow::Result<bool> {
        Ok(self.0.is_enabled()?)
    }

    pub fn set(&self, on: bool) -> anyhow::Result<()> {
        anyhow::ensure!(!on || self.1, "This path cannot be used for desktop autostart");
        if on { self.0.enable()? } else { self.0.disable()? }
        Ok(())
    }
}

/// Goes inside double quotes in the desktop file, so the path must not contain `"`, `'`, `$`, `` ` `` or `\`.
fn wait_then_run(run_sh: &Path) -> String {
    let p = run_sh.display();
    format!("until [ -x '{p}' ]; do sleep 1; done; exec '{p}'")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn waits_for_run_sh_to_appear_then_runs_it() {
        let dir = tempfile::tempdir().unwrap();
        let (run_sh, ran) = (dir.path().join("run.sh"), dir.path().join("ran"));
        let mut sh = std::process::Command::new("/bin/sh").args(["-c", &wait_then_run(&run_sh)]).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(sh.try_wait().unwrap().is_none(), "still waiting while run.sh is missing");
        std::fs::write(&run_sh, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&run_sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(sh.wait().unwrap().success());
        assert!(ran.exists());
    }
}
