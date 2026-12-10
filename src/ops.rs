//! Query and maintenance commands built on libalpm and pacman.

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use console::style;
use serde::Serialize;

use crate::aur::{AurClient, AurPackage};
use crate::config::{self, Config, ReviewMode};
use crate::deps::compare;
use crate::install::{self, InstallOptions};
use crate::isolation;
use crate::pacman::{self, PacmanDb};
use crate::paths::Paths;
use crate::ui;

#[derive(Debug, Clone, Serialize)]
pub struct SearchRow {
    pub source: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub votes: u64,
    pub popularity: f64,
    pub out_of_date: bool,
    pub installed: bool,
}

pub fn search(
    config: &Config,
    query: &str,
    aur_only: bool,
    repo_only: bool,
    json: bool,
    limit: usize,
) -> Result<()> {
    let db = PacmanDb::open()?;
    let aur = AurClient::new(config)?;
    let mut rows = Vec::new();
    let mut seen = BTreeMap::new();

    if !aur_only {
        for pkg in db.search_repo(query) {
            let installed = db.installed(&pkg.name).is_some();
            seen.insert(pkg.name.clone(), rows.len());
            rows.push(SearchRow {
                source: pkg.repo.unwrap_or_else(|| "repo".to_owned()),
                name: pkg.name,
                version: pkg.version,
                description: pkg.description,
                votes: 0,
                popularity: 0.0,
                out_of_date: false,
                installed,
            });
        }
    }

    if !repo_only {
        for pkg in aur.search(query)? {
            if seen.contains_key(&pkg.name) {
                continue;
            }
            seen.insert(pkg.name.clone(), rows.len());
            let out_of_date = pkg.is_out_of_date();
            let installed = db.installed(&pkg.name).is_some();
            rows.push(SearchRow {
                source: "aur".to_owned(),
                name: pkg.name,
                version: pkg.version,
                description: pkg.description,
                votes: pkg.votes,
                popularity: pkg.popularity,
                out_of_date,
                installed,
            });
        }
    }

    let needle = query.to_lowercase();
    rows.sort_by(|a, b| {
        let a_exact = a.name.to_lowercase() == needle;
        let b_exact = b.name.to_lowercase() == needle;
        b_exact
            .cmp(&a_exact)
            .then_with(|| source_rank(&a.source).cmp(&source_rank(&b.source)))
            .then_with(|| b.popularity.total_cmp(&a.popularity))
            .then_with(|| b.votes.cmp(&a.votes))
            .then_with(|| a.name.cmp(&b.name))
    });
    rows.truncate(limit);

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    if rows.is_empty() {
        ui::warn(&format!("no packages matched {query:?}"));
        return Ok(());
    }

    for row in rows {
        let label = if row.source == "aur" {
            style(format!("aur/{}", row.name)).magenta().bold()
        } else {
            style(format!("{}/{}", row.source, row.name)).green().bold()
        };
        let mut flags = String::new();
        if row.installed {
            flags.push_str(&style(" [installed]").cyan().to_string());
        }
        if row.out_of_date {
            flags.push_str(&style(" [out-of-date]").red().to_string());
        }
        if row.popularity > 0.0 {
            flags.push_str(
                &style(format!(" ({:.1}★)", row.popularity))
                    .dim()
                    .to_string(),
            );
        }
        println!("{label} {}{flags}", row.version);
        if let Some(description) = row.description {
            println!("    {description}");
        }
    }
    Ok(())
}

fn source_rank(source: &str) -> u8 {
    u8::from(source == "aur")
}

pub fn info(config: &Config, targets: &[String], json: bool) -> Result<()> {
    if targets.is_empty() {
        bail!("no targets given; try `nara info <package>`");
    }
    let db = PacmanDb::open()?;
    let aur = AurClient::new(config)?;

    for (index, target) in targets.iter().enumerate() {
        let (force_aur, name) = match target.split_once('/') {
            Some(("aur", name)) => (true, name),
            Some((_, name)) => (false, name),
            None => (false, target.as_str()),
        };

        if !force_aur {
            if let Some(pkg) = db.repo_package(name) {
                if json {
                    println!("{}", serde_json::to_string_pretty(&pkg_to_json(&pkg, &db))?);
                } else {
                    if index > 0 {
                        println!();
                    }
                    print_repo_info(&pkg, &db);
                }
                continue;
            }
        }

        match aur.info_one(name) {
            Ok(pkg) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&pkg)?);
                } else {
                    if index > 0 {
                        println!();
                    }
                    print_aur_info(&pkg);
                }
            }
            Err(error) => {
                if let Some(installed) = db.installed(name) {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&pkg_to_json(&installed, &db))?
                        );
                    } else {
                        if index > 0 {
                            println!();
                        }
                        print_repo_info(&installed, &db);
                    }
                } else {
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}

fn pkg_to_json(pkg: &crate::pacman::PkgInfo, db: &PacmanDb) -> serde_json::Value {
    serde_json::json!({
        "source": pkg.repo.clone().unwrap_or_else(|| "local".to_owned()),
        "name": &pkg.name,
        "version": &pkg.version,
        "description": &pkg.description,
        "url": &pkg.url,
        "depends": &pkg.depends,
        "make_depends": &pkg.make_depends,
        "provides": &pkg.provides,
        "conflicts": &pkg.conflicts,
        "groups": &pkg.groups,
        "licenses": &pkg.licenses,
        "installed": db.installed(&pkg.name).is_some(),
    })
}

fn print_repo_info(pkg: &crate::pacman::PkgInfo, db: &PacmanDb) {
    let repo = pkg.repo.as_deref().unwrap_or("local");
    println!("{}", style(format!("{repo}/{}", pkg.name)).bold());
    println!("Repository      : {repo}");
    println!("Name            : {}", pkg.name);
    println!("Version         : {}", pkg.version);
    if let Some(installed) = db.installed(&pkg.name) {
        println!("Installed       : {}", installed.version);
    } else {
        println!("Installed       : no");
    }
    print_common(
        pkg.description.as_deref(),
        pkg.url.as_deref(),
        &pkg.depends,
        &pkg.make_depends,
        &pkg.provides,
        &pkg.conflicts,
        &pkg.groups,
        &pkg.licenses,
    );
}

fn print_aur_info(pkg: &AurPackage) {
    println!("{}", style(format!("aur/{}", pkg.name)).magenta().bold());
    println!("Repository      : aur");
    println!("Name            : {}", pkg.name);
    println!("Version         : {}", pkg.version);
    println!(
        "Maintainer      : {}",
        pkg.maintainer.as_deref().unwrap_or("(orphaned)")
    );
    println!("Votes           : {}", pkg.votes);
    println!("Popularity      : {:.2}", pkg.popularity);
    println!(
        "Out-of-date     : {}",
        if pkg.is_out_of_date() { "yes" } else { "no" }
    );
    print_common(
        pkg.description.as_deref(),
        pkg.url.as_deref(),
        &pkg.depends,
        &pkg.make_depends,
        &pkg.provides,
        &pkg.conflicts,
        &pkg.groups,
        &pkg.licenses,
    );
    println!(
        "AUR URL         : https://aur.archlinux.org/packages/{}",
        pkg.name
    );
}

#[allow(clippy::too_many_arguments)]
fn print_common(
    description: Option<&str>,
    url: Option<&str>,
    depends: &[String],
    make_depends: &[String],
    provides: &[String],
    conflicts: &[String],
    groups: &[String],
    licenses: &[String],
) {
    println!("Description     : {}", description.unwrap_or("None"));
    println!("URL             : {}", url.unwrap_or("None"));
    if !depends.is_empty() {
        println!("Depends On      : {}", depends.join("  "));
    }
    if !make_depends.is_empty() {
        println!("Make Deps       : {}", make_depends.join("  "));
    }
    if !provides.is_empty() {
        println!("Provides        : {}", provides.join("  "));
    }
    if !conflicts.is_empty() {
        println!("Conflicts With  : {}", conflicts.join("  "));
    }
    if !groups.is_empty() {
        println!("Groups          : {}", groups.join("  "));
    }
    if !licenses.is_empty() {
        println!("Licenses        : {}", licenses.join("  "));
    }
}

#[derive(Debug, Clone, Default)]
pub struct UpgradeOptions {
    pub repo_only: bool,
    pub aur_only: bool,
    pub no_sync: bool,
    pub no_confirm: bool,
    pub review: Option<ReviewMode>,
    pub isolation: Option<crate::config::IsolationMode>,
    pub rebuild: bool,
}

pub fn upgrade(config: &Config, paths: &Paths, options: &UpgradeOptions) -> Result<()> {
    pacman::refuse_root()?;
    let mut did_repo = false;

    if !options.aur_only {
        let mut args = vec![if options.no_sync {
            "-Su".to_owned()
        } else {
            "-Syu".to_owned()
        }];
        if options.no_confirm {
            args.push("--noconfirm".to_owned());
        }
        ui::info("upgrading repository packages");
        pacman::pacman(config, &args)?;
        did_repo = true;
    }

    if options.repo_only {
        if did_repo {
            ui::success("repository upgrade complete");
        }
        return Ok(());
    }

    // Re-open the database so the local state reflects the repository upgrade.
    let db = PacmanDb::open()?;
    let aur = AurClient::new(config)?;
    let foreign = db.foreign_packages();
    if foreign.is_empty() {
        ui::success("no foreign packages to upgrade");
        return Ok(());
    }

    let names: Vec<String> = foreign.iter().map(|pkg| pkg.name.clone()).collect();
    let metadata = aur.info(&names)?;
    let mut upgrades = Vec::new();
    for installed in &foreign {
        if let Some(candidate) = metadata.get(&installed.name) {
            if compare(&candidate.version, &installed.version).is_gt() {
                upgrades.push(installed.name.clone());
            }
        }
    }

    if upgrades.is_empty() {
        ui::success("all foreign packages are current");
        return Ok(());
    }

    ui::info(&format!("AUR packages to upgrade: {}", upgrades.join(" ")));
    let install_options = InstallOptions {
        no_confirm: options.no_confirm,
        review: options.review,
        isolation: options.isolation,
        rebuild: options.rebuild,
        asdeps: false,
        aur_only: true,
        download_only: false,
        preserve_reasons: true,
    };
    install::install(config, paths, &upgrades, &install_options)
}

#[derive(Debug, Clone, Default)]
pub struct RemoveOptions {
    pub no_confirm: bool,
    pub recursive: bool,
    pub nosave: bool,
    pub cascade: bool,
}

pub fn remove(config: &Config, targets: &[String], options: &RemoveOptions) -> Result<()> {
    if targets.is_empty() {
        bail!("no targets given; try `nara remove <package>`");
    }
    pacman::refuse_root()?;
    let mut flags = String::from("-R");
    if options.recursive {
        flags.push('s');
    }
    if options.nosave {
        flags.push('n');
    }
    if options.cascade {
        flags.push('c');
    }
    let mut args = vec![flags];
    if options.no_confirm {
        args.push("--noconfirm".to_owned());
    }
    args.extend(targets.iter().cloned());
    ui::info(&format!("removing {}", targets.join(" ")));
    pacman::pacman(config, &args)
}

pub fn sync(config: &Config, no_confirm: bool) -> Result<()> {
    pacman::refuse_root()?;
    let mut args = vec!["-Sy".to_owned()];
    if no_confirm {
        args.push("--noconfirm".to_owned());
    }
    ui::info("synchronising repository databases");
    pacman::pacman(config, &args)
}

pub fn local_install(
    config: &Config,
    files: &[String],
    asdeps: bool,
    no_confirm: bool,
) -> Result<()> {
    if files.is_empty() {
        bail!("no package files given; try `nara install-files <file.pkg.tar.zst>`");
    }
    pacman::refuse_root()?;
    pacman::install_files(config, files, asdeps, no_confirm)
}

pub fn clean(
    config: &Config,
    paths: &Paths,
    all: bool,
    build: bool,
    no_confirm: bool,
) -> Result<()> {
    if all || !build {
        let flag = if all { "-Scc" } else { "-Sc" };
        ui::info(if all {
            "removing all cached packages"
        } else {
            "removing uninstalled cached packages"
        });
        let mut args = vec![flag.to_owned()];
        if no_confirm {
            args.push("--noconfirm".to_owned());
        }
        pacman::pacman(config, &args)?;
    }

    if build {
        if !ui::confirm(
            &format!("Remove the build directory {}?", paths.build_dir.display()),
            false,
            no_confirm,
        )? {
            ui::warn("skipped build directory removal");
            return Ok(());
        }
        ui::info("removing Nara build directory");
        crate::build::clean(paths)?;
    }
    Ok(())
}

pub fn outdated(config: &Config, json: bool) -> Result<()> {
    let db = PacmanDb::open()?;
    let aur = AurClient::new(config)?;
    let mut rows = Vec::new();

    for (local, repo) in db.outdated_repo_packages() {
        rows.push(serde_json::json!({
            "source": repo.repo,
            "name": local.name,
            "installed": local.version,
            "available": repo.version,
        }));
    }

    let foreign = db.foreign_packages();
    if !foreign.is_empty() {
        let names: Vec<String> = foreign.iter().map(|pkg| pkg.name.clone()).collect();
        let metadata = aur.info(&names)?;
        for local in foreign {
            if let Some(candidate) = metadata.get(&local.name) {
                if compare(&candidate.version, &local.version).is_gt() {
                    rows.push(serde_json::json!({
                        "source": "aur",
                        "name": local.name,
                        "installed": local.version,
                        "available": candidate.version,
                    }));
                }
            }
        }
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        ui::success("system is up to date");
        return Ok(());
    }
    for row in rows {
        println!(
            "{}/{} {} -> {}",
            style(row["source"].as_str().unwrap_or("repo")).green(),
            style(row["name"].as_str().unwrap_or("?")).bold(),
            style(row["installed"].as_str().unwrap_or("?")).dim(),
            style(row["available"].as_str().unwrap_or("?")).green()
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct ListOptions {
    pub foreign: bool,
    pub explicit: bool,
    pub deps: bool,
    pub orphans: bool,
    pub json: bool,
}

pub fn list(options: &ListOptions) -> Result<()> {
    let db = PacmanDb::open()?;
    let mut packages = if options.orphans {
        db.orphans()
    } else {
        db.installed_packages()
    };

    if options.foreign {
        packages.retain(|pkg| !db.is_in_repo(&pkg.name));
    }
    if options.explicit {
        packages.retain(|pkg| pkg.explicit);
    }
    if options.deps {
        packages.retain(|pkg| !pkg.explicit);
    }

    packages.sort_by(|a, b| a.name.cmp(&b.name));

    if options.json {
        let rows: Vec<_> = packages
            .iter()
            .map(|pkg| {
                serde_json::json!({
                    "name": pkg.name,
                    "version": pkg.version,
                    "explicit": pkg.explicit,
                    "foreign": !db.is_in_repo(&pkg.name),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    for pkg in packages {
        let marker = if db.is_in_repo(&pkg.name) {
            style("repo").green()
        } else {
            style("aur").magenta()
        };
        println!("{} {} {}", marker, style(&pkg.name).bold(), pkg.version);
    }
    Ok(())
}

pub fn doctor(config: &Config) -> Result<()> {
    let mut critical = Vec::new();
    let mut warnings = Vec::new();

    println!("{}", style("nara doctor").bold().underlined());
    println!("nara            : {}", env!("CARGO_PKG_VERSION"));
    println!("libalpm         : {}", alpm::version());

    println!("\n{}", style("tools").bold());
    for tool in [
        "pacman", "makepkg", "git", "fakeroot", "sudo", "doas", "bwrap",
    ] {
        let found = pacman::have_command(tool);
        let required = matches!(tool, "pacman" | "makepkg" | "git" | "fakeroot");
        if found {
            println!("  {} {tool}", style("ok").green());
        } else if required {
            println!("  {} {tool} (required)", style("missing").red());
            critical.push(tool.to_owned());
        } else {
            println!("  {} {tool} (optional)", style("missing").yellow());
            warnings.push(tool.to_owned());
        }
    }

    println!("\n{}", style("database").bold());
    match PacmanDb::open() {
        Ok(db) => {
            if db.has_sync_db() {
                println!(
                    "  {} repositories: {}",
                    style("ok").green(),
                    db.repos().join(" ")
                );
            } else {
                println!(
                    "  {} no sync database (run `sudo pacman -Sy`)",
                    style("missing").red()
                );
                critical.push("sync database".to_owned());
            }
            println!(
                "  {} {} installed packages",
                style("ok").green(),
                db.installed_packages().len()
            );
        }
        Err(error) => {
            println!("  {} {error}", style("missing").red());
            critical.push("libalpm database".to_owned());
        }
    }

    println!("\n{}", style("build isolation").bold());
    match isolation::select(config.general.isolation, true) {
        Ok(isolation) => println!("  {} {}", style("ok").green(), isolation.label()),
        Err(error) => {
            println!("  {} {error}", style("missing").yellow());
            warnings.push("isolation".to_owned());
        }
    }

    println!("\n{}", style("network").bold());
    match AurClient::new(config).and_then(|aur| aur.search("nara")) {
        Ok(results) => println!(
            "  {} AUR reachable ({} search results)",
            style("ok").green(),
            results.len()
        ),
        Err(error) => {
            println!("  {} {error}", style("failed").red());
            critical.push("AUR network".to_owned());
        }
    }

    println!("\n{}", style("config").bold());
    let path = config::config_path()?;
    println!("  path: {}", path.display());
    match config.validate() {
        Ok(()) => println!("  {} valid", style("ok").green()),
        Err(error) => {
            println!("  {} {error}", style("invalid").red());
            critical.push("config".to_owned());
        }
    }

    println!("\n{}", style("permissions").bold());
    if rustix::process::geteuid().is_root() {
        println!(
            "  {} running as root; builds are disabled",
            style("warning").yellow()
        );
        warnings.push("root".to_owned());
    } else {
        println!("  {} running as an unprivileged user", style("ok").green());
    }

    if !warnings.is_empty() {
        println!(
            "\n{} optional issues: {}",
            style("note:").yellow(),
            warnings.join(", ")
        );
    }
    if !critical.is_empty() {
        bail!("critical checks failed: {}", critical.join(", "));
    }
    ui::success("all critical checks passed");
    Ok(())
}

/// Print the config path and effective configuration.
pub fn show_config() -> Result<()> {
    let path = config::config_path()?;
    println!("config file: {}", path.display());
    if path.exists() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        println!("\n{text}");
    } else {
        println!("\n(file does not exist; built-in defaults)\n");
        println!("{}", config::default_toml()?);
    }
    Ok(())
}

pub fn init_config() -> Result<()> {
    let path = config::ensure_default_config()?;
    ui::success(&format!("config written to {}", path.display()));
    Ok(())
}
