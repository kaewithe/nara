//! Terminal output and confirmation helpers.

use std::io::{IsTerminal, Write};

use anyhow::{bail, Result};
use console::style;

use crate::config::ColorMode;
use crate::resolve::AurPlan;

pub fn configure_colors(mode: ColorMode) {
    let enabled = match mode {
        ColorMode::Always => true,
        ColorMode::Never => false,
        ColorMode::Auto => {
            std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
        }
    };
    console::set_colors_enabled(enabled);
}

pub fn info(message: &str) {
    println!("{} {message}", style("::").blue().bold());
}

pub fn warn(message: &str) {
    eprintln!("{} {message}", style("warning:").yellow().bold());
}

pub fn success(message: &str) {
    println!("{} {message}", style("ok:").green().bold());
}

/// Ask a yes/no question. Returns the default when input is empty.
pub fn confirm(prompt: &str, default_yes: bool, no_confirm: bool) -> Result<bool> {
    if no_confirm {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        bail!("confirmation required but stdin is not a terminal; pass --noconfirm");
    }
    let hint = if default_yes { "[Y/n]" } else { "[y/N]" };
    print!("{} {prompt} {hint} ", style("?").yellow().bold());
    std::io::stdout().flush().ok();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    let answer = answer.trim().to_ascii_lowercase();
    if answer.is_empty() {
        return Ok(default_yes);
    }
    Ok(matches!(answer.as_str(), "y" | "yes"))
}

pub struct PlanView<'a> {
    pub repo_targets: &'a [String],
    pub repo_deps: &'a [String],
    pub aur: &'a AurPlan,
}

pub fn print_plan(view: &PlanView<'_>) {
    println!();
    println!("{}", style("transaction plan").bold().underlined());

    if !view.repo_targets.is_empty() {
        println!(
            "  {} {}",
            style("repo").green().bold(),
            view.repo_targets.join(" ")
        );
    }
    if !view.repo_deps.is_empty() {
        println!(
            "  {} {}",
            style("deps").dim().bold(),
            view.repo_deps.join(" ")
        );
    }
    if !view.aur.build_order.is_empty() {
        println!("  {}", style("aur").magenta().bold());
        for pkg in &view.aur.build_order {
            println!(
                "    {} {}",
                style(&pkg.name).bold(),
                style(&pkg.version).dim()
            );
            if let Some(description) = &pkg.description {
                println!("      {}", style(description).dim());
            }
        }
    }
    if !view.aur.up_to_date.is_empty() {
        println!(
            "  {} {}",
            style("up to date").dim().bold(),
            view.aur.up_to_date.join(" ")
        );
    }
    for warning in &view.aur.warnings {
        warn(warning);
    }
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noconfirm_skips_tty_check() {
        assert!(confirm("ok?", false, true).unwrap());
    }
}
