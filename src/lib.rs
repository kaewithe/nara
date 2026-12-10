//! Nara: a modern, safe, and comfortable AUR helper.

#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    clippy::struct_excessive_bools,
    clippy::too_many_lines
)]

pub mod aur;
pub mod build;
pub mod cli;
pub mod config;
pub mod deps;
pub mod install;
pub mod isolation;
pub mod ops;
pub mod pacman;
pub mod paths;
pub mod resolve;
pub mod review;
pub mod source;
pub mod ui;

use anyhow::{bail, Result};
use clap::Parser;

use crate::cli::{Cli, Command};

/// Parse arguments and run the requested command.
pub fn run() -> Result<()> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = cli::translate(raw);
    let cli = Cli::parse_from(args);

    let config = config::Config::load()?;
    ui::configure_colors(config.general.color);
    let paths = paths::Paths::resolve(&config)?;
    let no_confirm = cli.no_confirm;

    match cli.command {
        Command::Install(args) => {
            let options = install::InstallOptions {
                no_confirm,
                review: args.review,
                isolation: args.isolation,
                rebuild: args.rebuild,
                asdeps: args.asdeps,
                aur_only: args.aur,
                download_only: args.download_only,
                preserve_reasons: false,
            };
            install::install(&config, &paths, &args.targets, &options)
        }
        Command::Search(args) => ops::search(
            &config,
            &args.query.join(" "),
            args.aur,
            args.repo,
            args.json,
            args.limit,
        ),
        Command::Info(args) => ops::info(&config, &args.targets, args.json),
        Command::Upgrade(args) => {
            if args.repo_only && args.aur_only {
                bail!("--repo-only and --aur-only cannot be combined");
            }
            let options = ops::UpgradeOptions {
                repo_only: args.repo_only,
                aur_only: args.aur_only,
                no_sync: args.no_sync,
                no_confirm,
                review: args.review,
                isolation: args.isolation,
                rebuild: args.rebuild,
            };
            ops::upgrade(&config, &paths, &options)
        }
        Command::Remove(args) => {
            let options = ops::RemoveOptions {
                no_confirm,
                recursive: args.recursive,
                nosave: args.nosave,
                cascade: args.cascade,
            };
            ops::remove(&config, &args.targets, &options)
        }
        Command::Clean(args) => ops::clean(&config, &paths, args.all, args.build, no_confirm),
        Command::Outdated(args) => ops::outdated(&config, args.json),
        Command::Review(args) => install::review_targets(&config, &paths, &args.targets),
        Command::Fetch(args) => install::fetch(&config, &paths, &args.targets),
        Command::List(args) => {
            let options = ops::ListOptions {
                foreign: args.foreign,
                explicit: args.explicit,
                deps: args.deps,
                orphans: args.orphans,
                json: args.json,
            };
            ops::list(&options)
        }
        Command::Sync(_args) => ops::sync(&config, no_confirm),
        Command::InstallFiles(args) => {
            ops::local_install(&config, &args.files, args.asdeps, no_confirm)
        }
        Command::Doctor => ops::doctor(&config),
        Command::Config(args) => {
            if args.path {
                println!("{}", config::config_path()?.display());
                Ok(())
            } else if args.init {
                ops::init_config()
            } else {
                ops::show_config()
            }
        }
    }
}
