use std::process::Command;

fn nara() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nara"))
}

#[test]
fn help_lists_subcommands() {
    let output = nara().arg("--help").output().expect("run nara --help");
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    for command in ["install", "search", "upgrade", "doctor", "config"] {
        assert!(text.contains(command), "missing {command} in help:\n{text}");
    }
}

#[test]
fn version_is_reported() {
    let output = nara()
        .arg("--version")
        .output()
        .expect("run nara --version");
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn pacman_search_flag_maps_to_search_help() {
    let output = nara()
        .args(["-Ss", "--help"])
        .output()
        .expect("run nara -Ss --help");
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
    assert!(text.contains("search"), "unexpected help output:\n{text}");
}

#[test]
fn pacman_upgrade_flag_maps_to_upgrade_help() {
    let output = nara()
        .args(["-Syu", "--help"])
        .output()
        .expect("run nara -Syu --help");
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
    assert!(text.contains("upgrade"), "unexpected help output:\n{text}");
}
