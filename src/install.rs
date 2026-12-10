//! The end-to-end AUR install transaction.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use console::style;

use crate::aur::AurClient;
use crate::build::Builder;
use crate::config::{Config, ReviewMode};
use crate::deps::DepSpec;
use crate::isolation;
use crate::pacman::{self, PacmanDb};
use crate::paths::Paths;
use crate::resolve;
use crate::review::{ReviewOptions, Reviewer};
use crate::source;
use crate::ui;

#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    pub no_confirm: bool,
    pub review: Option<ReviewMode>,
    pub isolation: Option<crate::config::IsolationMode>,
    pub rebuild: bool,
    pub asdeps: bool,
    pub aur_only: bool,
    pub download_only: bool,
    /// Retain each package's previous install reason (used by upgrades).
    pub preserve_reasons: bool,
}

pub fn install(
    config: &Config,
    paths: &Paths,
    targets: &[String],
    options: &InstallOptions,
) -> Result<()> {
    if targets.is_empty() {
        bail!("no targets given; try `nara install <package>`");
    }
    pacman::refuse_root()?;
    pacman::check_db_lock()?;
    paths.ensure()?;

    let db = PacmanDb::open()?;
    if !db.has_sync_db() {
        bail!("no pacman sync database found; run `sudo pacman -Sy` first");
    }
    let aur = AurClient::new(config)?;

    let mut repo_targets = Vec::new();
    let mut aur_specs = Vec::new();
    let mut already_current = Vec::new();

    for raw in targets {
        let (force_aur, name) = match raw.split_once('/') {
            Some(("aur", name)) => (true, name),
            Some((_, name)) => (options.aur_only, name),
            None => (options.aur_only, raw.as_str()),
        };
        let spec: DepSpec = name
            .parse()
            .with_context(|| format!("invalid target {raw:?}"))?;

        if !force_aur {
            if let Some(repo) = db.repo_package(&spec.name) {
                match db.installed(&spec.name) {
                    Some(installed)
                        if crate::deps::compare(&installed.version, &repo.version).is_ge() =>
                    {
                        already_current.push(format!("{} {}", spec.name, installed.version));
                    }
                    _ => repo_targets.push(spec.name.clone()),
                }
                continue;
            }
        }

        aur_specs.push(spec);
    }

    let plan = resolve::resolve(&db, &aur, &aur_specs, options.rebuild)?;

    let mut repo_install: BTreeSet<String> = plan.repo_deps.clone();
    repo_install.extend(repo_targets.iter().cloned());

    let repo_deps_view: Vec<String> = plan.repo_deps.iter().cloned().collect();
    ui::print_plan(&ui::PlanView {
        repo_targets: &repo_targets,
        repo_deps: &repo_deps_view,
        aur: &plan,
    });

    if !already_current.is_empty() {
        ui::info(&format!("already current: {}", already_current.join(", ")));
    }

    let has_work = !repo_install.is_empty() || !plan.build_order.is_empty();

    if !has_work {
        ui::success("nothing to do");
        return Ok(());
    }

    if !ui::confirm("Proceed with this transaction?", true, options.no_confirm)? {
        ui::warn("aborted");
        return Ok(());
    }

    if options.download_only {
        if !repo_install.is_empty() {
            let mut args = vec!["-Sw".to_owned(), "--noconfirm".to_owned()];
            args.extend(repo_install.iter().cloned());
            pacman::pacman(config, &args)?;
        }
        for pkg in &plan.build_order {
            let tree = source::checkout(config, paths, pkg.base())?;
            ui::info(&format!(
                "downloaded {} to {}",
                tree.pkgbase,
                tree.dir.display()
            ));
        }
        return Ok(());
    }

    // Repository packages are installed as dependencies first. Explicit
    // targets are marked afterwards, so pre-existing explicit reasons survive.
    if !repo_install.is_empty() {
        ui::info(&format!(
            "installing repository packages: {}",
            repo_install.iter().cloned().collect::<Vec<_>>().join(" ")
        ));
        let packages: Vec<String> = repo_install.iter().cloned().collect();
        pacman::install_repo(config, &packages, true)?;
    }

    let isolation =
        isolation::select(options.isolation.unwrap_or(config.general.isolation), false)?;
    let builder = Builder::new(config, paths);
    let reviewer = Reviewer::new(config, paths);
    let review_options = ReviewOptions {
        mode: options.review,
        no_confirm: options.no_confirm,
    };

    let mut explicit: BTreeSet<String> = BTreeSet::new();
    if !options.asdeps {
        explicit.extend(repo_targets.iter().cloned());
        explicit.extend(plan.explicit.iter().cloned());
    }

    // When upgrading, keep each package's existing install reason instead of
    // turning every upgraded dependency into an explicit package.
    if options.preserve_reasons {
        let pre_explicit: BTreeSet<String> = plan
            .packages
            .keys()
            .filter(|name| {
                db.installed(name)
                    .is_some_and(|installed| installed.explicit)
            })
            .cloned()
            .collect();
        explicit.retain(|name| pre_explicit.contains(name));
    }

    // Preserve explicit reasons for packages that were already explicit before
    // we reinstall them as dependencies during the build.
    let mut preserve_explicit = BTreeSet::new();
    for pkg in &plan.build_order {
        for candidate in plan.packages.values() {
            if candidate.base() != pkg.base() {
                continue;
            }
            if db
                .installed(&candidate.name)
                .is_some_and(|installed| installed.explicit)
            {
                preserve_explicit.insert(candidate.name.clone());
            }
        }
    }

    let mut built: Vec<PathBuf> = Vec::new();
    for pkg in &plan.build_order {
        let tree = source::checkout(config, paths, pkg.base())?;

        if !reviewer.review(&tree, &pkg.version, review_options)? {
            bail!("aborted by user during review of {}", pkg.name);
        }

        let result = builder.build(&tree, &pkg.version, isolation, options.rebuild)?;

        let files: Vec<String> = result
            .packages
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        ui::info(&format!(
            "installing {} built package(s) from {}",
            files.len(),
            pkg.name
        ));
        pacman::install_files(config, &files, true, true)?;
        built.extend(result.packages);
    }

    if !options.asdeps {
        let mut mark: BTreeSet<String> = explicit;
        mark.extend(preserve_explicit);
        let mark: Vec<String> = mark.into_iter().collect();
        if !mark.is_empty() {
            pacman::mark_explicit(config, &mark)?;
        }
    }

    ui::success(&format!(
        "installed {} AUR package base(s) and {} repository package(s)",
        plan.build_order.len(),
        repo_install.len()
    ));
    if !built.is_empty() {
        ui::info(&format!(
            "build artefacts are in {}",
            paths.build_dir.display()
        ));
    }

    Ok(())
}

/// Show the current PKGBUILD (or a diff against the trusted snapshot) without
/// building anything.
pub fn review_targets(config: &Config, paths: &Paths, targets: &[String]) -> Result<()> {
    pacman::refuse_root()?;
    paths.ensure()?;
    if targets.is_empty() {
        bail!("no targets given; try `nara review <package>`");
    }
    let db = PacmanDb::open()?;
    let aur = AurClient::new(config)?;
    let specs: Vec<DepSpec> = targets
        .iter()
        .map(|target| target.parse())
        .collect::<Result<_>>()?;
    let plan = resolve::resolve(&db, &aur, &specs, true)?;
    let reviewer = Reviewer::new(config, paths);
    if plan.build_order.is_empty() {
        ui::success("nothing to review");
        return Ok(());
    }
    for pkg in &plan.build_order {
        let tree = source::checkout(config, paths, pkg.base())?;
        println!(
            "\n{} {} {}",
            style("review").cyan().bold(),
            style(&pkg.name).bold(),
            style(&pkg.version).dim()
        );
        reviewer.preview(&tree)?;
    }
    Ok(())
}

/// Check out AUR sources without building them.
pub fn fetch(config: &Config, paths: &Paths, targets: &[String]) -> Result<()> {
    pacman::refuse_root()?;
    paths.ensure()?;
    if targets.is_empty() {
        bail!("no targets given; try `nara fetch <package>`");
    }
    let db = PacmanDb::open()?;
    let aur = AurClient::new(config)?;
    let specs: Vec<DepSpec> = targets
        .iter()
        .map(|target| target.parse())
        .collect::<Result<_>>()?;

    let plan = resolve::resolve(&db, &aur, &specs, true)?;
    if plan.build_order.is_empty() {
        ui::success("nothing to fetch");
        return Ok(());
    }
    for pkg in &plan.build_order {
        let tree = source::checkout(config, paths, pkg.base())?;
        ui::info(&format!("{} -> {}", tree.pkgbase, tree.dir.display()));
    }
    Ok(())
}
