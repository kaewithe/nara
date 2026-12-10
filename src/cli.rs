//! Command-line surface, including translation of pacman/yay-style flags into
//! modern subcommands.

use std::collections::{BTreeSet, HashSet};

use clap::{Args, Parser, Subcommand};

use crate::config::{IsolationMode, ReviewMode};

pub const PROGRAM: &str = "nara";

#[derive(Debug, Parser)]
#[command(
    name = "nara",
    version,
    about = "A modern, safe, and comfortable AUR helper",
    long_about = "Nara builds AUR packages in an isolated sandbox by default, reviews PKGBUILDs before building, and hands the final transaction to pacman.",
    arg_required_else_help = true,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Assume yes for all prompts.
    #[arg(long, global = true)]
    pub no_confirm: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Install repository and AUR packages in one transaction.
    Install(InstallArgs),
    /// Search repository and AUR packages.
    Search(SearchArgs),
    /// Show package metadata.
    Info(InfoArgs),
    /// Upgrade repository and AUR packages.
    Upgrade(UpgradeArgs),
    /// Remove packages through pacman.
    Remove(RemoveArgs),
    /// Clean caches and build directories.
    Clean(CleanArgs),
    /// List packages with outdated versions.
    Outdated(OutdatedArgs),
    /// Show a PKGBUILD (or a diff) without building.
    Review(ReviewArgs),
    /// Clone or update AUR sources without building.
    Fetch(FetchArgs),
    /// List installed packages.
    List(ListArgs),
    /// Synchronise pacman's repository databases.
    Sync(SyncArgs),
    /// Install local package archives.
    InstallFiles(InstallFilesArgs),
    /// Check the system for common problems.
    Doctor,
    /// Show or initialise the configuration.
    Config(ConfigArgs),
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    #[arg(required = true, num_args = 1..)]
    pub targets: Vec<String>,
    #[arg(long, value_enum)]
    pub review: Option<ReviewMode>,
    #[arg(long, value_enum)]
    pub isolation: Option<IsolationMode>,
    #[arg(long)]
    pub rebuild: bool,
    #[arg(long)]
    pub asdeps: bool,
    #[arg(long)]
    pub aur: bool,
    #[arg(long, alias = "downloadonly")]
    pub download_only: bool,
    #[arg(long, hide = true)]
    pub needed: bool,
    #[arg(long, hide = true)]
    pub asexplicit: bool,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    #[arg(required = true, num_args = 1..)]
    pub query: Vec<String>,
    #[arg(long)]
    pub aur: bool,
    #[arg(long)]
    pub repo: bool,
    #[arg(long)]
    pub json: bool,
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct InfoArgs {
    #[arg(required = true, num_args = 1..)]
    pub targets: Vec<String>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct UpgradeArgs {
    #[arg(long)]
    pub repo_only: bool,
    #[arg(long)]
    pub aur_only: bool,
    #[arg(long)]
    pub no_sync: bool,
    #[arg(long, value_enum)]
    pub review: Option<ReviewMode>,
    #[arg(long, value_enum)]
    pub isolation: Option<IsolationMode>,
    #[arg(long)]
    pub rebuild: bool,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    #[arg(required = true, num_args = 1..)]
    pub targets: Vec<String>,
    #[arg(long)]
    pub recursive: bool,
    #[arg(long)]
    pub nosave: bool,
    #[arg(long)]
    pub cascade: bool,
}

#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Remove all cached packages, including current ones.
    #[arg(long)]
    pub all: bool,
    /// Remove Nara's build directory.
    #[arg(long)]
    pub build: bool,
}

#[derive(Debug, Args)]
pub struct OutdatedArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ReviewArgs {
    #[arg(required = true, num_args = 1..)]
    pub targets: Vec<String>,
}

#[derive(Debug, Args)]
pub struct FetchArgs {
    #[arg(required = true, num_args = 1..)]
    pub targets: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    #[arg(long)]
    pub foreign: bool,
    #[arg(long)]
    pub explicit: bool,
    #[arg(long)]
    pub deps: bool,
    #[arg(long)]
    pub orphans: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct SyncArgs {}

#[derive(Debug, Args)]
pub struct InstallFilesArgs {
    #[arg(required = true, num_args = 1..)]
    pub files: Vec<String>,
    #[arg(long)]
    pub asdeps: bool,
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    /// Write the default configuration if it does not exist.
    #[arg(long)]
    pub init: bool,
    /// Only print the configuration path.
    #[arg(long)]
    pub path: bool,
}

/// Translate `nara -Syu`, `nara -Ss foo`, `nara -Rns foo`, and friends into
/// the equivalent modern subcommand invocation.
pub fn translate(raw: Vec<String>) -> Vec<String> {
    let Some(op_index) = raw.iter().position(|arg| parse_op(arg).is_some()) else {
        let mut out = vec![PROGRAM.to_owned()];
        out.extend(raw);
        return out;
    };
    let Some((op, _)) = parse_op(&raw[op_index]) else {
        let mut out = vec![PROGRAM.to_owned()];
        out.extend(raw);
        return out;
    };

    let (flags, consumed) = collect_flags(&raw, op, op_index);
    let clean_all = op == 'S' && count_flag(&raw, 'c') >= 2;
    let (subcommand, extra) = map_operation(op, &flags, clean_all);

    let mut out = vec![PROGRAM.to_owned(), subcommand.to_owned()];
    out.extend(extra.iter().map(ToString::to_string));
    append_filtered(&mut out, &raw, &consumed);
    out
}

fn parse_op(token: &str) -> Option<(char, Vec<char>)> {
    if !token.starts_with('-') || token.starts_with("--") {
        return None;
    }
    let chars: Vec<char> = token.chars().skip(1).collect();
    let op = chars
        .iter()
        .copied()
        .find(|c| matches!(c, 'S' | 'R' | 'Q' | 'G' | 'U'))?;
    Some((op, chars))
}

fn supported_short(op: char) -> &'static [char] {
    match op {
        'S' => &['s', 'i', 'c', 'w', 'y', 'u'],
        'R' => &['n', 's', 'c'],
        'Q' => &['u', 'i', 'm', 'e', 'd', 't'],
        _ => &[],
    }
}

fn collect_flags(raw: &[String], op: char, op_index: usize) -> (HashSet<char>, BTreeSet<usize>) {
    let mut flags = HashSet::new();
    let mut consumed = BTreeSet::new();
    consumed.insert(op_index);
    if let Some((_, chars)) = parse_op(&raw[op_index]) {
        flags.extend(chars);
    }
    let supported = supported_short(op);
    for (index, arg) in raw.iter().enumerate() {
        if index == op_index {
            continue;
        }
        let Some(short) = arg.strip_prefix('-') else {
            continue;
        };
        if short.starts_with('-') || short.chars().count() != 1 {
            continue;
        }
        let Some(flag) = short.chars().next() else {
            continue;
        };
        if supported.contains(&flag) {
            flags.insert(flag);
            consumed.insert(index);
        }
    }
    (flags, consumed)
}

fn count_flag(raw: &[String], needle: char) -> usize {
    raw.iter()
        .filter(|arg| arg.starts_with('-') && !arg.starts_with("--"))
        .flat_map(|arg| arg.chars())
        .filter(|c| *c == needle)
        .count()
}

fn map_operation(
    op: char,
    flags: &HashSet<char>,
    clean_all: bool,
) -> (&'static str, Vec<&'static str>) {
    match op {
        'S' => {
            if flags.contains(&'s') {
                ("search", vec![])
            } else if flags.contains(&'i') {
                ("info", vec![])
            } else if flags.contains(&'c') {
                ("clean", if clean_all { vec!["--all"] } else { vec![] })
            } else if flags.contains(&'w') {
                ("install", vec!["--download-only"])
            } else if flags.contains(&'y') && !flags.contains(&'u') {
                ("sync", vec![])
            } else if flags.contains(&'u') {
                (
                    "upgrade",
                    if flags.contains(&'y') {
                        vec![]
                    } else {
                        vec!["--no-sync"]
                    },
                )
            } else {
                ("install", vec![])
            }
        }
        'R' => {
            let mut extra = Vec::new();
            if flags.contains(&'s') {
                extra.push("--recursive");
            }
            if flags.contains(&'n') {
                extra.push("--nosave");
            }
            if flags.contains(&'c') {
                extra.push("--cascade");
            }
            ("remove", extra)
        }
        'Q' => {
            if flags.contains(&'u') {
                ("outdated", vec![])
            } else if flags.contains(&'i') {
                ("info", vec![])
            } else {
                let mut extra = Vec::new();
                if flags.contains(&'t') {
                    extra.push("--orphans");
                } else if flags.contains(&'m') {
                    extra.push("--foreign");
                }
                if flags.contains(&'e') {
                    extra.push("--explicit");
                }
                if flags.contains(&'d') && !flags.contains(&'t') {
                    extra.push("--deps");
                }
                ("list", extra)
            }
        }
        'G' => ("fetch", vec![]),
        'U' => ("install-files", vec![]),
        _ => ("install", vec![]),
    }
}

const IGNORED_VALUE_FLAGS: &[&str] = &[
    "config",
    "dbpath",
    "root",
    "cachedir",
    "gpgdir",
    "hookdir",
    "logfile",
    "sysroot",
    "arch",
    "ignore",
    "ignoregroup",
    "overwrite",
    "assume-installed",
    "print-format",
    "color",
];

const IGNORED_FLAGS: &[&str] = &[
    "noprogressbar",
    "noedit",
    "edit",
    "print",
    "noscriptlet",
    "disable-download-timeout",
    "verbose",
    "debug",
];

fn append_filtered(out: &mut Vec<String>, raw: &[String], consumed: &BTreeSet<usize>) {
    let mut skip_next = false;
    for (index, arg) in raw.iter().enumerate() {
        if consumed.contains(&index) {
            continue;
        }
        if skip_next {
            skip_next = false;
            continue;
        }
        match arg.as_str() {
            "--noconfirm" => {
                out.push("--no-confirm".to_owned());
                continue;
            }
            "-v" => {
                continue;
            }
            "--downloadonly" => {
                out.push("--download-only".to_owned());
                continue;
            }
            "--needed" | "--asdeps" | "--rebuild" | "--aur" | "--no-confirm"
            | "--download-only" => {
                out.push(arg.clone());
                continue;
            }
            "--asexplicit" => {
                // Explicit is the default for `install`.
                continue;
            }
            _ => {}
        }

        if let Some(long) = arg.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or_default();
            if IGNORED_VALUE_FLAGS.contains(&name) {
                if !long.contains('=') {
                    skip_next = true;
                }
                continue;
            }
            if IGNORED_FLAGS.contains(&name) {
                continue;
            }
        }

        out.push(arg.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translate_str(input: &str) -> Vec<String> {
        translate(input.split_whitespace().map(str::to_owned).collect())
    }

    #[test]
    fn passes_modern_commands_through() {
        let args = translate_str("search --json rust");
        assert_eq!(args, vec!["nara", "search", "--json", "rust"]);
    }

    #[test]
    fn translates_install() {
        let args = translate_str("-S spotify");
        assert_eq!(args, vec!["nara", "install", "spotify"]);
    }

    #[test]
    fn translates_sysupgrade() {
        let args = translate_str("-Syu --noconfirm");
        assert_eq!(args, vec!["nara", "upgrade", "--no-confirm"]);
    }

    #[test]
    fn translates_search_and_info() {
        assert_eq!(translate_str("-Ss rust").first().unwrap(), "nara");
        assert_eq!(translate_str("-Ss rust")[1], "search");
        assert_eq!(translate_str("-Si rust")[1], "info");
    }

    #[test]
    fn translates_remove_flags() {
        let args = translate_str("-Rns foo");
        assert_eq!(
            args,
            vec!["nara", "remove", "--recursive", "--nosave", "foo"]
        );
    }

    #[test]
    fn translates_orphans() {
        let args = translate_str("-Qdt");
        assert_eq!(args, vec!["nara", "list", "--orphans"]);
    }

    #[test]
    fn translates_clean() {
        assert_eq!(translate_str("-Sc"), vec!["nara", "clean"]);
        assert_eq!(translate_str("-Scc"), vec!["nara", "clean", "--all"]);
    }

    #[test]
    fn translates_download_only() {
        let args = translate_str("-Sw foo");
        assert_eq!(args, vec!["nara", "install", "--download-only", "foo"]);
    }

    #[test]
    fn drops_unsupported_pacman_options() {
        let args = translate_str("-Syu -v --debug --color=auto --noprogressbar");
        assert_eq!(args, vec!["nara", "upgrade"]);
    }

    #[test]
    fn merges_separate_yu_flags() {
        let args = translate_str("-S -y -u");
        assert_eq!(args, vec!["nara", "upgrade"]);
    }
}
