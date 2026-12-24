//! Tests of the `ink` executable's help.

use std::process::Command;

#[test]
fn help_prints_the_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_ink"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let version = concat!("ink ", env!("CARGO_PKG_VERSION"));
    assert_eq!(stdout.lines().next(), Some(version));
}
