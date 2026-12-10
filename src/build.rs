//! makepkg execution and artefact discovery.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use console::style;

use crate::config::Config;
use crate::isolation::{self, Isolation};
use crate::pacman;
use crate::paths::Paths;
use crate::source::SourceTree;

#[derive(Debug, Clone)]
pub struct BuildResult {
    pub packages: Vec<PathBuf>,
    pub duration_secs: u64,
}

pub struct Builder<'a> {
    config: &'a Config,
    paths: &'a Paths,
}

impl<'a> Builder<'a> {
    pub fn new(config: &'a Config, paths: &'a Paths) -> Self {
        Self { config, paths }
    }

    /// Build a checked-out package base, returning the generated archives.
    pub fn build(
        &self,
        tree: &SourceTree,
        version: &str,
        isolation: Isolation,
        force: bool,
    ) -> Result<BuildResult> {
        pacman::refuse_root()?;
        if !pacman::have_command("makepkg") {
            bail!("makepkg was not found; install base-devel");
        }

        let mut args = vec!["--nodeps".to_owned(), "--noconfirm".to_owned()];
        if force {
            args.push("--force".to_owned());
        }
        args.extend(self.config.build.makepkg_flags.iter().cloned());

        let mut command = isolation::build_command(
            self.config,
            isolation,
            &tree.dir,
            &self.paths.build_dir,
            &args,
        )?;

        command.env("FAKEROOTDONTTRYCHOWN", "1");

        if let Some(jobs) = self.config.build.jobs {
            command.env("MAKEFLAGS", format!("-j{jobs}"));
            command.env("NINJAFLAGS", format!("-j{jobs}"));
            command.env("CARGO_BUILD_JOBS", jobs.to_string());
        }

        println!(
            "\n{} {} {} ({})",
            style("building").cyan().bold(),
            style(&tree.pkgbase).bold(),
            style(version).dim(),
            isolation.label()
        );

        let started = Instant::now();
        let status = command
            .status()
            .with_context(|| format!("failed to run makepkg in {}", tree.dir.display()))?;
        if !status.success() {
            bail!(
                "build of {} failed with {status}; inspect the output above",
                tree.pkgbase
            );
        }

        let packages = collect_packages(&tree.dir)?;
        if packages.is_empty() {
            bail!(
                "build of {} succeeded but produced no package archives",
                tree.pkgbase
            );
        }

        Ok(BuildResult {
            packages,
            duration_secs: started.elapsed().as_secs(),
        })
    }
}

/// Find package archives in a makepkg working directory.
pub fn collect_packages(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut packages = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("failed to read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        let is_signature = std::path::Path::new(&lower)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sig"));
        if lower.contains(".pkg.tar.") && !is_signature {
            packages.push(path);
        }
    }
    packages.sort();
    Ok(packages)
}

/// Remove Nara's build directory.
pub fn clean(paths: &Paths) -> Result<()> {
    if paths.build_dir.exists() {
        fs::remove_dir_all(&paths.build_dir)
            .with_context(|| format!("failed to remove {}", paths.build_dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_package_archives() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("foo-1.0-1-x86_64.pkg.tar.zst"), b"x").unwrap();
        fs::write(dir.path().join("foo-1.0-1-x86_64.pkg.tar.zst.sig"), b"x").unwrap();
        fs::write(dir.path().join("PKGBUILD"), b"x").unwrap();
        let packages = collect_packages(dir.path()).unwrap();
        assert_eq!(packages.len(), 1);
        assert!(packages[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".pkg.tar.zst"));
    }
}
