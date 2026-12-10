//! Build isolation. Nara defaults to bubblewrap and falls back to plain
//! makepkg only when the sandbox is unavailable or explicitly disabled.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use console::style;

use crate::config::{Config, IsolationMode};
use crate::pacman::have_command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    Bwrap,
    None,
}

impl Isolation {
    pub fn label(self) -> &'static str {
        match self {
            Isolation::Bwrap => "bubblewrap",
            Isolation::None => "plain",
        }
    }
}

/// Pick an isolation backend, honouring the user's preference.
pub fn select(mode: IsolationMode, quiet: bool) -> Result<Isolation> {
    match mode {
        IsolationMode::None => Ok(Isolation::None),
        IsolationMode::Bwrap => {
            if !have_command("bwrap") {
                bail!("isolation = \"bwrap\" was requested but bubblewrap is not installed");
            }
            if !probe() {
                bail!(
                    "bubblewrap is installed but cannot create a sandbox (are user namespaces enabled?)"
                );
            }
            Ok(Isolation::Bwrap)
        }
        IsolationMode::Auto => {
            if have_command("bwrap") && probe() {
                Ok(Isolation::Bwrap)
            } else {
                if !quiet {
                    eprintln!(
                        "{} bubblewrap is unavailable; building directly on the host",
                        style("warning:").yellow().bold()
                    );
                }
                Ok(Isolation::None)
            }
        }
    }
}

fn probe() -> bool {
    Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .arg("true")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Build the command that runs `makepkg` in the selected isolation mode.
pub fn build_command(
    config: &Config,
    isolation: Isolation,
    build_dir: &Path,
    cache_dir: &Path,
    makepkg_args: &[String],
) -> Result<Command> {
    match isolation {
        Isolation::None => {
            let mut command = Command::new("makepkg");
            command.args(makepkg_args).current_dir(build_dir);
            Ok(command)
        }
        Isolation::Bwrap => build_bwrap_command(config, build_dir, cache_dir, makepkg_args),
    }
}

fn build_bwrap_command(
    config: &Config,
    build_dir: &Path,
    cache_dir: &Path,
    makepkg_args: &[String],
) -> Result<Command> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set; cannot prepare the sandbox")?;
    let home_str = home.to_string_lossy().into_owned();
    let build_str = absolute(build_dir)?.to_string_lossy().into_owned();
    let cache_str = absolute(cache_dir)?.to_string_lossy().into_owned();

    let mut command = Command::new("bwrap");
    command.args([
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-uts",
        "--unshare-ipc",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]);
    if config.build.unshare_net {
        command.args(["--unshare-net"]);
    } else {
        command.args(["--share-net"]);
    }

    command.args(["--tmpfs", "/tmp", "--tmpfs", "/run", "--tmpfs", "/home"]);
    // Keep DNS working when /etc/resolv.conf points into /run/systemd.
    if Path::new("/run/systemd/resolve").is_dir() {
        command.args(["--dir", "/run/systemd", "--dir", "/run/systemd/resolve"]);
        command.args(["--ro-bind", "/run/systemd/resolve", "/run/systemd/resolve"]);
    }

    command.args(["--bind"]).arg(&build_str).arg("/tmp/build");
    command.args(["--bind"]).arg(&cache_str).arg("/tmp/cache");

    // A writable HOME lives inside the cache bind so makepkg can create
    // configuration, keyrings, and build-state files without exposing the
    // real home directory to the build.
    let sandbox_home = cache_dir.join(".sandbox-home");
    std::fs::create_dir_all(&sandbox_home)
        .with_context(|| format!("failed to create {}", sandbox_home.display()))?;
    let sandbox_home_str = "/tmp/cache/.sandbox-home".to_owned();

    let gnupg = home.join(".gnupg");
    if gnupg.is_dir() {
        command
            .arg("--ro-bind")
            .arg(&gnupg)
            .arg(format!("{sandbox_home_str}/.gnupg"));
    }

    for bind in &config.build.extra_bwrap_binds {
        let (source, destination) = bind
            .split_once('=')
            .map_or((bind.as_str(), bind.as_str()), |(source, destination)| {
                (source, destination)
            });
        let source = expand_home(source, &home_str);
        let destination = expand_home(destination, &home_str);
        command.arg("--bind-try").arg(source).arg(destination);
    }

    command.args([
        "--setenv",
        "HOME",
        &sandbox_home_str,
        "--setenv",
        "XDG_CACHE_HOME",
        "/tmp/cache",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--chdir",
        "/tmp/build",
        "makepkg",
    ]);
    command.args(makepkg_args);
    Ok(command)
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn expand_home(value: &str, home: &str) -> String {
    if let Some(rest) = value.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else if value == "~" {
        home.to_owned()
    } else {
        value.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BuildConfig, GeneralConfig};

    fn config() -> Config {
        Config {
            general: GeneralConfig::default(),
            build: BuildConfig::default(),
            ..Config::default()
        }
    }

    #[test]
    fn expands_home_paths() {
        assert_eq!(expand_home("~/.cargo", "/home/me"), "/home/me/.cargo");
        assert_eq!(expand_home("/tmp/x", "/home/me"), "/tmp/x");
    }

    #[test]
    fn selects_none_explicitly() {
        assert_eq!(select(IsolationMode::None, true).unwrap(), Isolation::None);
    }

    #[test]
    fn bwrap_command_contains_core_mounts() {
        let dir = tempfile::tempdir().unwrap();
        let command =
            build_bwrap_command(&config(), dir.path(), dir.path(), &["--nodeps".to_owned()])
                .unwrap();
        let rendered = format!("{command:?}");
        assert!(rendered.contains("--unshare-pid"));
        assert!(rendered.contains("--die-with-parent"));
        assert!(rendered.contains("/tmp/build"));
        assert!(rendered.contains("/tmp/cache"));
        assert!(rendered.contains("makepkg"));
    }
}
