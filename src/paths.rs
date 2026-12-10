//! XDG-aware path resolution.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// Resolve `$XDG_CONFIG_HOME` or `~/.config`.
pub fn config_root() -> Result<PathBuf> {
    Ok(xdg_dir("XDG_CONFIG_HOME", ".config")?.join("nara"))
}

/// Resolve `$XDG_STATE_HOME` or `~/.local/state`.
pub fn state_root() -> Result<PathBuf> {
    Ok(xdg_dir("XDG_STATE_HOME", ".local/state")?.join("nara"))
}

/// Resolve `$XDG_CACHE_HOME` or `~/.cache`.
pub fn cache_root() -> Result<PathBuf> {
    Ok(xdg_dir("XDG_CACHE_HOME", ".cache")?.join("nara"))
}

fn xdg_dir(env_var: &str, fallback: &str) -> Result<PathBuf> {
    if let Some(value) = std::env::var_os(env_var) {
        let path = PathBuf::from(value);
        if !path.as_os_str().is_empty() {
            return Ok(path);
        }
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(fallback))
}

/// Resolved locations used at runtime.
#[derive(Debug, Clone)]
pub struct Paths {
    pub state_dir: PathBuf,
    pub build_dir: PathBuf,
    pub trust_file: PathBuf,
    pub snapshots_dir: PathBuf,
    pub logs_dir: PathBuf,
}

impl Paths {
    pub fn resolve(config: &crate::config::Config) -> Result<Self> {
        let state_dir = config.resolved_state_dir()?;
        let build_dir = config.resolved_build_dir()?;
        Ok(Self {
            trust_file: state_dir.join("trust.json"),
            snapshots_dir: state_dir.join("pkgbuilds"),
            logs_dir: state_dir.join("logs"),
            state_dir,
            build_dir,
        })
    }

    /// Create the directories Nara writes to.
    pub fn ensure(&self) -> Result<()> {
        for dir in [
            &self.state_dir,
            &self.build_dir,
            &self.snapshots_dir,
            &self.logs_dir,
        ] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_override_is_used() {
        // Use a unique variable value to avoid clashing with the real home.
        std::env::set_var("XDG_TEST_NARA", "/tmp/xdg-test");
        let path = xdg_dir("XDG_TEST_NARA", ".cache").unwrap();
        assert_eq!(path, PathBuf::from("/tmp/xdg-test"));
        std::env::remove_var("XDG_TEST_NARA");
    }
}
