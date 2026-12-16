#![cfg(not(feature = "tui"))]

use std::process::Command;

#[test]
fn cli_only_build_requires_a_subcommand() {
    let output = Command::new(env!("CARGO_BIN_EXE_operettui"))
        .output()
        .expect("run CLI-only binary");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Usage:"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("this build has no TUI"));
}
