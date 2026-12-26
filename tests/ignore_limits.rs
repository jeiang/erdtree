//! Ignore files that the `ignore` crate cannot take as one, so `walk_oracle.rs` cannot check them.

use std::fs;
use tempfile::TempDir;

mod utils;

/// Which of the files `names` are shown in a repository with this `.gitignore`.
fn shown(ignore: &str, names: &[&str]) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    fs::write(dir.path().join(".gitignore"), ignore).unwrap();
    for name in names {
        fs::write(dir.path().join(name), "").unwrap();
    }
    utils::paths(dir.path(), &[])
}

/// `regex` refuses the first pattern, and building the second needs more stack than there is.
#[test]
fn deeply_nested_groups_do_not_affect_other_lines() {
    for depth in [250, 100_000] {
        let nested = format!("{}a{}", "{".repeat(depth), "}".repeat(depth));
        let ignore = format!("*.log\n{nested}\n!keep.log\n");
        assert_eq!(
            shown(&ignore, &["a.log", "b.txt", "keep.log"]),
            ["b.txt", "keep.log"],
            "{depth} groups"
        );
    }
}

/// More lines with wildcards than one matcher takes.
#[test]
fn the_last_match_decides_in_a_large_file() {
    let other: String = (0..250).map(|i| format!("*other{i}*\n")).collect();
    let ignore = format!("*.log\n!a.txt\n{other}!keep.log\n*.txt\n");
    assert_eq!(
        shown(&ignore, &["a.log", "a.txt", "b.md", "keep.log", "other249"]),
        ["b.md", "keep.log"]
    );
}
