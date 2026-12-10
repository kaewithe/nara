//! libalpm queries and pacman command execution.
//!
//! Nara reads package metadata straight from libalpm (fast, accurate, and
//! consistent with pacman). Transactions are delegated to `pacman` itself so
//! hooks, scriptlets, signing, and conflict handling behave exactly as users
//! expect.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use alpm::{Alpm, Package, PackageReason, SigLevel, Usage};
use anyhow::{bail, Context, Result};

use crate::config::{Config, PrivilegeMode};
use crate::deps::compare;

pub const PACMAN_DB: &str = "/var/lib/pacman";
pub const PACMAN_SYNC: &str = "/var/lib/pacman/sync";

/// Owned snapshot of the package fields Nara needs.
#[derive(Debug, Clone)]
pub struct PkgInfo {
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub url: Option<String>,
    pub repo: Option<String>,
    pub explicit: bool,
    pub depends: Vec<String>,
    pub make_depends: Vec<String>,
    pub check_depends: Vec<String>,
    pub provides: Vec<String>,
    pub conflicts: Vec<String>,
    pub groups: Vec<String>,
    pub licenses: Vec<String>,
    pub installed_size: i64,
    pub build_date: i64,
    pub install_date: Option<i64>,
    pub packager: Option<String>,
}

impl PkgInfo {
    fn from_package(pkg: &Package, repo: Option<String>, explicit: bool) -> Self {
        Self {
            name: pkg.name().to_owned(),
            version: pkg.version().to_string(),
            description: pkg.desc().map(str::to_owned),
            url: pkg.url().map(str::to_owned),
            repo,
            explicit,
            depends: pkg.depends().iter().map(ToString::to_string).collect(),
            make_depends: pkg.makedepends().iter().map(ToString::to_string).collect(),
            check_depends: pkg.checkdepends().iter().map(ToString::to_string).collect(),
            provides: pkg.provides().iter().map(ToString::to_string).collect(),
            conflicts: pkg.conflicts().iter().map(ToString::to_string).collect(),
            groups: pkg.groups().iter().map(str::to_owned).collect(),
            licenses: pkg.licenses().iter().map(str::to_owned).collect(),
            installed_size: pkg.isize(),
            build_date: pkg.build_date(),
            install_date: pkg.install_date(),
            packager: pkg.packager().map(str::to_owned),
        }
    }

    /// True when a repository satisfies this package name.
    pub fn is_repo(&self) -> bool {
        self.repo.is_some()
    }
}

/// A repository package that satisfies a dependency.
#[derive(Debug, Clone)]
pub struct RepoSatisfier {
    pub name: String,
    pub version: String,
    pub repo: String,
}

/// A package installed on the system.
#[derive(Debug, Clone)]
pub struct InstalledSatisfier {
    pub name: String,
    pub version: String,
    pub provides: Vec<String>,
}

pub struct PacmanDb {
    alpm: Alpm,
    repos: Vec<String>,
}

impl PacmanDb {
    /// Open the system database and register the sync databases that pacman
    /// has already downloaded.
    pub fn open() -> Result<Self> {
        let alpm = Alpm::new("/", PACMAN_DB).context("failed to initialise libalpm")?;
        let mut repos = Vec::new();

        if let Ok(entries) = fs::read_dir(PACMAN_SYNC) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("db") {
                    continue;
                }
                let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    continue;
                };
                if alpm.register_syncdb(name, SigLevel::NONE).is_ok() {
                    repos.push(name.to_owned());
                }
            }
        }

        // Repositories are sorted so queries are deterministic.
        repos.sort();
        for db in alpm.syncdbs() {
            let _ = db.set_usage(Usage::ALL);
        }
        let _ = alpm.localdb().set_usage(Usage::ALL);

        Ok(Self { alpm, repos })
    }

    pub fn repos(&self) -> &[String] {
        &self.repos
    }

    pub fn has_sync_db(&self) -> bool {
        !self.repos.is_empty()
    }

    /// Exact installed package lookup by name.
    pub fn installed(&self, name: &str) -> Option<PkgInfo> {
        let pkg = self.alpm.localdb().pkg(name).ok()?;
        Some(PkgInfo::from_package(pkg, None, is_explicit(pkg)))
    }

    /// Installed package (or provider) that satisfies a dependency string.
    pub fn installed_satisfier(&self, dep: &str) -> Option<InstalledSatisfier> {
        let pkg = self.alpm.localdb().pkgs().find_satisfier(dep.to_owned())?;
        Some(InstalledSatisfier {
            name: pkg.name().to_owned(),
            version: pkg.version().to_string(),
            provides: pkg.provides().iter().map(ToString::to_string).collect(),
        })
    }

    /// Repository package (or provider) that satisfies a dependency string.
    pub fn repo_satisfier(&self, dep: &str) -> Option<RepoSatisfier> {
        let pkg = self.alpm.syncdbs().find_satisfier(dep.to_owned())?;
        let repo = pkg
            .db()
            .map_or_else(|| "repo".to_owned(), |db| db.name().to_owned());
        Some(RepoSatisfier {
            name: pkg.name().to_owned(),
            version: pkg.version().to_string(),
            repo,
        })
    }

    /// Exact repository package lookup, preferring the highest version.
    pub fn repo_package(&self, name: &str) -> Option<PkgInfo> {
        let mut best: Option<PkgInfo> = None;
        for db in self.alpm.syncdbs() {
            let Ok(pkg) = db.pkg(name) else {
                continue;
            };
            let info = PkgInfo::from_package(pkg, Some(db.name().to_owned()), false);
            match &best {
                Some(current) if compare(&info.version, &current.version).is_le() => {}
                _ => best = Some(info),
            }
        }
        best
    }

    /// Is this package name present in a sync database?
    pub fn is_in_repo(&self, name: &str) -> bool {
        self.alpm.syncdbs().iter().any(|db| db.pkg(name).is_ok())
    }

    /// All packages installed locally.
    pub fn installed_packages(&self) -> Vec<PkgInfo> {
        self.alpm
            .localdb()
            .pkgs()
            .iter()
            .map(|pkg| PkgInfo::from_package(pkg, None, is_explicit(pkg)))
            .collect()
    }

    /// Installed packages that no sync database knows about (AUR/foreign).
    pub fn foreign_packages(&self) -> Vec<PkgInfo> {
        self.installed_packages()
            .into_iter()
            .filter(|pkg| !self.is_in_repo(&pkg.name))
            .collect()
    }

    /// Installed packages that were pulled in as dependencies and are no
    /// longer required by anything explicitly installed.
    pub fn orphans(&self) -> Vec<PkgInfo> {
        self.alpm
            .localdb()
            .pkgs()
            .iter()
            .filter(|pkg| !is_explicit(pkg) && pkg.required_by().is_empty())
            .map(|pkg| PkgInfo::from_package(pkg, None, false))
            .collect()
    }

    /// Repository packages whose version is newer than the installed one.
    pub fn outdated_repo_packages(&self) -> Vec<(PkgInfo, PkgInfo)> {
        let mut outdated = Vec::new();
        for local in self.installed_packages() {
            if let Some(repo) = self.repo_package(&local.name) {
                if compare(&repo.version, &local.version).is_gt() {
                    outdated.push((local, repo));
                }
            }
        }
        outdated
    }

    /// Search repository packages by name or description.
    pub fn search_repo(&self, query: &str) -> Vec<PkgInfo> {
        let needle = query.to_lowercase();
        let mut seen = HashSet::new();
        let mut results = Vec::new();
        for db in self.alpm.syncdbs() {
            for pkg in db.pkgs() {
                let matches = pkg.name().to_lowercase().contains(&needle)
                    || pkg
                        .desc()
                        .is_some_and(|desc| desc.to_lowercase().contains(&needle));
                if !matches {
                    continue;
                }
                if !seen.insert(pkg.name().to_owned()) {
                    continue;
                }
                results.push(PkgInfo::from_package(
                    pkg,
                    Some(db.name().to_owned()),
                    false,
                ));
            }
        }
        results
    }
}

fn is_explicit(pkg: &Package) -> bool {
    pkg.reason() == PackageReason::Explicit
}

/// Does a command exist on PATH?
pub fn have_command(name: &str) -> bool {
    which::which(name).is_ok()
}

/// Build the privilege-escalation prefix for the final pacman call.
pub fn escalation_prefix(config: &Config) -> Result<Vec<String>> {
    if rustix::process::geteuid().is_root() {
        return Ok(Vec::new());
    }
    let mode = config.privilege.escalate;
    let tool = match mode {
        PrivilegeMode::Sudo => "sudo",
        PrivilegeMode::Doas => "doas",
        PrivilegeMode::None => {
            bail!("this operation needs root; run Nara as a normal user with sudo/doas available")
        }
        PrivilegeMode::Auto => {
            if have_command("sudo") {
                "sudo"
            } else if have_command("doas") {
                "doas"
            } else {
                bail!("neither sudo nor doas was found; cannot install packages");
            }
        }
    };
    if !have_command(tool) {
        bail!("privilege tool {tool:?} was not found on PATH");
    }
    let mut prefix = vec![tool.to_owned()];
    prefix.extend(config.privilege.flags.iter().cloned());
    Ok(prefix)
}

/// Run an escalated command and inherit stdin/stdout/stderr.
pub fn run_privileged(config: &Config, program: &str, args: &[String]) -> Result<()> {
    let prefix = escalation_prefix(config)?;
    let (head, rest) = prefix
        .split_first()
        .map_or(("", &[][..]), |(head, rest)| (head.as_str(), rest));
    let mut command = if head.is_empty() {
        Command::new(program)
    } else {
        let mut command = Command::new(head);
        command.args(rest).arg(program);
        command
    };
    command.args(args);
    command.stdin(Stdio::inherit());
    command.stdout(Stdio::inherit());
    command.stderr(Stdio::inherit());
    let status = command
        .status()
        .with_context(|| format!("failed to run {program}"))?;
    if !status.success() {
        bail!("{program} exited with {status}");
    }
    Ok(())
}

/// Run pacman with the given arguments (no escalation).
pub fn run_pacman_capture(args: &[String]) -> Result<Output> {
    Command::new("pacman")
        .args(args)
        .output()
        .context("failed to run pacman")
}

/// Install repository packages.
pub fn install_repo(config: &Config, packages: &[String], asdeps: bool) -> Result<()> {
    if packages.is_empty() {
        return Ok(());
    }
    let mut args = vec![
        "-S".to_owned(),
        "--noconfirm".to_owned(),
        "--needed".to_owned(),
    ];
    if asdeps {
        args.push("--asdeps".to_owned());
    }
    args.extend(packages.iter().cloned());
    run_privileged(config, "pacman", &args)
}

/// Install locally built package archives.
pub fn install_files(
    config: &Config,
    files: &[String],
    asdeps: bool,
    no_confirm: bool,
) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let mut args = vec!["-U".to_owned()];
    if no_confirm {
        args.push("--noconfirm".to_owned());
    }
    if asdeps {
        args.push("--asdeps".to_owned());
    }
    args.extend(files.iter().cloned());
    run_privileged(config, "pacman", &args)
}

/// Change the install reason of packages to explicit.
pub fn mark_explicit(config: &Config, packages: &[String]) -> Result<()> {
    if packages.is_empty() {
        return Ok(());
    }
    let mut args = vec!["-D".to_owned(), "--asexplicit".to_owned()];
    args.extend(packages.iter().cloned());
    run_privileged(config, "pacman", &args)
}

/// Sync, upgrade, remove, or clean through pacman.
pub fn pacman(config: &Config, args: &[String]) -> Result<()> {
    run_privileged(config, "pacman", args)
}

/// Refuse to run build operations as root.
pub fn refuse_root() -> Result<()> {
    if rustix::process::geteuid().is_root() {
        bail!("do not run Nara as root; it builds packages as your user and escalates only for pacman");
    }
    Ok(())
}

/// Fail early with a helpful message when pacman's database is locked.
pub fn check_db_lock() -> Result<()> {
    let lock = Path::new("/var/lib/pacman/db.lck");
    if lock.exists() {
        bail!(
            "pacman database is locked ({}); wait for the other process to finish",
            lock.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_system_database() {
        // This test only runs on an Arch system with a local database.
        if !Path::new(PACMAN_DB).exists() {
            return;
        }
        let db = PacmanDb::open().unwrap();
        assert!(
            !db.repos().is_empty(),
            "expected at least one sync database"
        );
        assert!(
            db.installed("pacman").is_some() || db.installed("bash").is_some(),
            "expected a base package to be installed"
        );
    }

    #[test]
    fn detects_missing_commands() {
        assert!(have_command("pacman"));
        assert!(!have_command("nara-command-that-does-not-exist"));
    }
}
