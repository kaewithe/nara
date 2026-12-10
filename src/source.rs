//! AUR source checkout and content hashing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::paths::Paths;

/// A checked-out AUR package base.
#[derive(Debug, Clone)]
pub struct SourceTree {
    pub pkgbase: String,
    pub dir: PathBuf,
}

impl SourceTree {
    pub fn pkgbuild(&self) -> PathBuf {
        self.dir.join("PKGBUILD")
    }

    pub fn srcinfo(&self) -> PathBuf {
        self.dir.join(".SRCINFO")
    }

    pub fn read_pkgbuild(&self) -> Result<String> {
        fs::read_to_string(self.pkgbuild()).with_context(|| {
            format!(
                "package base {:?} has no readable PKGBUILD at {}",
                self.pkgbase,
                self.pkgbuild().display()
            )
        })
    }
}

/// Clone or update the AUR repository for `pkgbase` into the build directory.
pub fn checkout(config: &Config, paths: &Paths, pkgbase: &str) -> Result<SourceTree> {
    let dir = paths.build_dir.join(pkgbase);
    let url = format!(
        "{}/{}.git",
        config.general.aur_url.trim_end_matches('/'),
        pkgbase
    );

    if dir.join(".git").is_dir() {
        update(&dir)?;
    } else {
        if dir.exists() {
            fs::remove_dir_all(&dir)
                .with_context(|| format!("failed to clear {}", dir.display()))?;
        }
        clone(&url, &dir)?;
    }

    if !dir.join("PKGBUILD").is_file() {
        bail!("AUR checkout for {pkgbase} is missing PKGBUILD (is the package deleted?)");
    }

    Ok(SourceTree {
        pkgbase: pkgbase.to_owned(),
        dir,
    })
}

fn clone(url: &str, dir: &Path) -> Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let output = Command::new("git")
        .args(["clone", "--depth=1", "--single-branch", url])
        .arg(dir)
        .output()
        .context("failed to run git clone")?;
    if !output.status.success() {
        bail!(
            "git clone of {url} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn update(dir: &Path) -> Result<()> {
    let fetch = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["fetch", "--depth=1", "origin", "master"])
        .output()
        .context("failed to run git fetch")?;
    if !fetch.status.success() {
        bail!(
            "git fetch in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&fetch.stderr).trim()
        );
    }

    for args in [vec!["reset", "--hard", "FETCH_HEAD"], vec!["clean", "-fdx"]] {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(&args)
            .output()
            .with_context(|| format!("failed to run git {}", args.join(" ")))?;
        if !output.status.success() {
            bail!(
                "git {} in {} failed: {}",
                args.join(" "),
                dir.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
    }
    Ok(())
}

/// List every content file in a checkout, relative to its root.
pub fn list_files(dir: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    collect_files(dir, dir, &mut files)?;
    files.sort();
    Ok(files)
}

/// Hash every tracked content file in the checkout. Build artefacts are removed
/// by `git clean -fdx`, so this only covers package sources.
pub fn hash_tree(dir: &Path) -> Result<String> {
    let files = list_files(dir)?;

    let mut hasher = Sha256::new();
    for relative in files {
        hasher.update(relative.as_bytes());
        hasher.update([0u8]);
        let content = fs::read(dir.join(&relative))
            .with_context(|| format!("failed to read {}", dir.join(&relative).display()))?;
        hasher.update(&content);
        hasher.update([0u8]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("failed to read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_name() == ".git" {
            continue;
        }
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_files(root, &path, out)?;
        } else if file_type.is_file() {
            let relative = path
                .strip_prefix(root)
                .context("path escaped its root")?
                .to_string_lossy()
                .into_owned();
            out.push(relative);
        }
    }
    Ok(())
}

/// Find `.install` files referenced by a PKGBUILD (best effort).
pub fn install_files(dir: &Path, pkgbuild: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for line in pkgbuild.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "install" {
            continue;
        }
        let value = value.trim().trim_matches(|c| c == '\'' || c == '"');
        if value.is_empty() {
            continue;
        }
        let path = dir.join(value);
        if path.is_file() && !files.contains(&path) {
            files.push(path);
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn hashes_files_deterministically() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("PKGBUILD"), "pkgname=foo\n").unwrap();
        fs::write(dir.path().join(".SRCINFO"), "pkgbase = foo\n").unwrap();
        let first = hash_tree(dir.path()).unwrap();
        let second = hash_tree(dir.path()).unwrap();
        assert_eq!(first, second);

        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(dir.path().join("PKGBUILD"))
            .unwrap();
        writeln!(file, "pkgver=1").unwrap();
        let changed = hash_tree(dir.path()).unwrap();
        assert_ne!(first, changed);
    }

    #[test]
    fn ignores_git_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join(".git/config"), "secret").unwrap();
        fs::write(dir.path().join("PKGBUILD"), "pkgname=foo\n").unwrap();
        let with_git = hash_tree(dir.path()).unwrap();
        fs::remove_file(dir.path().join(".git/config")).unwrap();
        assert_eq!(with_git, hash_tree(dir.path()).unwrap());
    }

    #[test]
    fn finds_install_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("foo.install"), "post_install() {}").unwrap();
        let files = install_files(dir.path(), "pkgname=foo\ninstall=foo.install\n");
        assert_eq!(files.len(), 1);
    }
}
