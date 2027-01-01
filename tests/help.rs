#![cfg(not(windows))]

use std::process::Command;

#[test]
fn readme_usage_matches_help() {
    let readme = std::fs::read_to_string("README.md")
        .expect("read README.md")
        .replace("\r\n", "\n");
    let expected = readme
        .split("$ erd --help\n")
        .nth(1)
        .expect("README has an erd --help block")
        .split("\n```")
        .next()
        .expect("README erd --help block ends");
    let out = Command::new(env!("CARGO_BIN_EXE_erd"))
        .arg("--help")
        .output()
        .expect("run erd --help");
    assert!(out.status.success(), "erd --help failed: {:?}", out.status);
    let actual = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert_eq!(actual.trim_end(), expected.trim_end());
}
