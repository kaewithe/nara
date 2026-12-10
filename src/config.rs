//! Configuration loading and defaults.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths;

/// How PKGBUILDs are reviewed before a build.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ReviewMode {
    /// Always show the PKGBUILD (and a diff when one exists).
    Always,
    /// Only show a diff when the PKGBUILD changed since it was last trusted.
    #[default]
    Changed,
    /// Never review. Only for users who fully understand the risk.
    Never,
}

/// How builds are isolated from the host.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum IsolationMode {
    /// Use bubblewrap when available, fall back to plain makepkg with a warning.
    #[default]
    Auto,
    /// Require bubblewrap; refuse to build if it is unavailable.
    Bwrap,
    /// Run makepkg directly on the host (paru/yay behaviour).
    None,
}

/// How Nara picks a privilege escalation tool for the final pacman step.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrivilegeMode {
    /// Use sudo, then doas, then fail.
    #[default]
    Auto,
    Sudo,
    Doas,
    /// Do not escalate; only usable when already root.
    None,
}

/// When to emit ANSI colours.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralConfig {
    pub review: ReviewMode,
    pub confirm: bool,
    pub isolation: IsolationMode,
    pub color: ColorMode,
    /// Base URL of the AUR (no trailing slash required).
    pub aur_url: String,
    /// Override the build directory. Defaults to the XDG cache directory.
    pub build_dir: Option<PathBuf>,
    /// Override the state directory (trust database, snapshots).
    pub state_dir: Option<PathBuf>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            review: ReviewMode::Changed,
            confirm: true,
            isolation: IsolationMode::Auto,
            color: ColorMode::Auto,
            aur_url: "https://aur.archlinux.org".to_owned(),
            build_dir: None,
            state_dir: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuildConfig {
    /// Extra arguments appended to `makepkg`.
    pub makepkg_flags: Vec<String>,
    /// Extra host paths bound read-write into the bubblewrap sandbox.
    pub extra_bwrap_binds: Vec<String>,
    /// Cut network access inside the sandbox. Many builds download sources,
    /// so this is off by default.
    pub unshare_net: bool,
    /// Number of parallel build jobs exported as MAKEFLAGS/NINJAFLAGS.
    pub jobs: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RpcConfig {
    pub timeout_secs: u64,
    /// Maximum number of packages per AUR info request.
    pub batch_size: usize,
    /// Number of retries for transient AUR failures.
    pub retries: u32,
}

impl Default for RpcConfig {
    fn default() -> Self {
        Self {
            timeout_secs: 20,
            batch_size: 100,
            retries: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivilegeConfig {
    pub escalate: PrivilegeMode,
    /// Extra arguments passed before the command, e.g. `["-E"]`.
    pub flags: Vec<String>,
}

impl Default for PrivilegeConfig {
    fn default() -> Self {
        Self {
            escalate: PrivilegeMode::Auto,
            flags: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub general: GeneralConfig,
    pub build: BuildConfig,
    pub rpc: RpcConfig,
    pub privilege: PrivilegeConfig,
}

impl Config {
    /// Load configuration from `NARA_CONFIG`, `$XDG_CONFIG_HOME/nara/config.toml`,
    /// or `~/.config/nara/config.toml`. A missing file yields defaults.
    pub fn load() -> Result<Self> {
        let path = config_path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&path)
            .with_context(|| format!("failed to read config at {}", path.display()))?;
        let config: Self = toml::from_str(&text)
            .with_context(|| format!("failed to parse config at {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.rpc.batch_size == 0 || self.rpc.batch_size > 500 {
            anyhow::bail!("rpc.batch_size must be between 1 and 500");
        }
        if self.rpc.timeout_secs == 0 {
            anyhow::bail!("rpc.timeout_secs must be greater than 0");
        }
        if !self.general.aur_url.starts_with("https://")
            && !self.general.aur_url.starts_with("http://")
        {
            anyhow::bail!("general.aur_url must be an http(s) URL");
        }
        Ok(())
    }

    pub fn resolved_build_dir(&self) -> Result<PathBuf> {
        if let Some(dir) = &self.general.build_dir {
            return Ok(dir.clone());
        }
        Ok(paths::cache_root()?.join("build"))
    }

    pub fn resolved_state_dir(&self) -> Result<PathBuf> {
        if let Some(dir) = &self.general.state_dir {
            return Ok(dir.clone());
        }
        paths::state_root()
    }
}

/// Path to the configuration file that would be read.
pub fn config_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("NARA_CONFIG") {
        return Ok(PathBuf::from(path));
    }
    Ok(paths::config_root()?.join("config.toml"))
}

/// Render the default configuration as commented TOML.
pub fn default_toml() -> Result<String> {
    let config = Config::default();
    let body = toml::to_string_pretty(&config).context("failed to render default config")?;
    Ok(format!(
        "# Nara configuration\n\
         # Documentation: https://github.com/kae/nara\n\
         #\n\
         # review  = \"always\" | \"changed\" | \"never\"\n\
         # isolation = \"auto\" | \"bwrap\" | \"none\"\n\
         # color = \"auto\" | \"always\" | \"never\"\n\
         # escalate = \"auto\" | \"sudo\" | \"doas\" | \"none\"\n\
         \n{body}"
    ))
}

/// Write the default configuration if it does not exist yet.
pub fn ensure_default_config() -> Result<PathBuf> {
    let path = config_path()?;
    if path.exists() {
        return Ok(path);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(&path, default_toml()?)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let config = Config::default();
        config.validate().unwrap();
        assert_eq!(config.general.review, ReviewMode::Changed);
        assert_eq!(config.general.isolation, IsolationMode::Auto);
    }

    #[test]
    fn parses_partial_config() {
        let config: Config = toml::from_str(
            r#"
            [general]
            review = "always"
            confirm = false

            [build]
            unshare_net = true
            "#,
        )
        .unwrap();
        assert_eq!(config.general.review, ReviewMode::Always);
        assert!(!config.general.confirm);
        assert!(config.build.unshare_net);
        assert_eq!(config.rpc.batch_size, 100);
    }

    #[test]
    fn rejects_unknown_fields() {
        let result = toml::from_str::<Config>(
            r"
            [general]
            definitely_not_real = true
            ",
        );
        assert!(result.is_err());
    }

    #[test]
    fn rejects_bad_batch_size() {
        let mut config = Config::default();
        config.rpc.batch_size = 0;
        assert!(config.validate().is_err());
    }
}
