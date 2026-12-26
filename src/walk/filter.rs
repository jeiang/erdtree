//! Which walked entries are kept, besides the ignore rules: the hidden-entry policy, the
//! `--exclude` and `--no-git` globs, and the entry filter of `--include`, `--pattern` and
//! `--file-type`. All globs are rooted at the canonical root.

use super::glob::{self, Globs, Subject, Syntax};
use crate::{context::file, fs::stat::Kind};
use regex::Regex;
use std::{borrow::Borrow, path::Path};

/// A glob or regular expression that does not compile.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Glob(#[from] glob::Error),

    #[error("{0}")]
    Regex(#[from] regex::Error),
}

/// A walked entry offered to the [`EntryFilter`].
pub(super) struct Entry<'a> {
    /// Full path of the entry, below the canonical root.
    pub path: &'a Path,
    /// Type of the entry; of the link target when symlinks are followed.
    pub kind: Kind,
    /// Depth below the root, which is depth 0.
    pub depth: usize,
    /// Whether the hidden-file filter applies: the name starts with `.` or, on Windows, the
    /// entry has the hidden attribute.
    pub hidden: bool,
}

/// What happens to hidden entries.
pub enum Hidden {
    /// `--hidden`: shown.
    Show,
    /// Skipped by the ignore rules (a rule may still whitelist one).
    Hide,
    /// `--include` without `--hidden`: skipped unless they match the `--include` globs. The ignore
    /// rules cannot make such exceptions, so the [`EntryFilter`] skips them instead.
    HideExcept(Globs),
}

impl Hidden {
    /// The policy of `--hidden` (`show`) and the `--include` globs.
    pub fn new(root: &Path, show: bool, include: &[String]) -> Result<Self, Error> {
        if show {
            return Ok(Self::Show);
        }

        if include.is_empty() {
            return Ok(Self::Hide);
        }

        let mut globs = Globs::new(root, Syntax::default());

        for glob in include {
            globs.add(glob.trim_start_matches('!'))?;
        }

        Ok(Self::HideExcept(globs))
    }

    pub const fn hidden_by_rules(&self) -> bool {
        matches!(self, Self::Hide)
    }
}

/// The globs of what to skip whatever the ignore files say: `.git` with `--no-git`, and those of
/// `--exclude`.
pub fn exclusions(root: &Path, no_git: bool, exclude: &[String]) -> Result<Globs, Error> {
    let mut globs = Globs::new(root, Syntax::default());

    if no_git {
        globs.add("!.git")?;
    }

    for glob in exclude {
        globs.add(&format!("!{}", glob.trim_start_matches('!')))?;
    }

    Ok(globs)
}

/// What `--pattern` matches: a regular expression against entry names, or a glob (rooted at
/// the root, optionally negated with a leading `!`) against entry paths.
pub enum Pattern {
    Regex(Regex),
    Glob { globs: Globs, negated: bool },
}

impl Pattern {
    /// `pattern` as a glob with `glob` or `iglob` (case-insensitive), else as a regular
    /// expression.
    pub fn new(root: &Path, pattern: &str, glob: bool, iglob: bool) -> Result<Self, Error> {
        if !(glob || iglob) {
            return Ok(Self::Regex(Regex::new(pattern)?));
        }

        let syntax = Syntax {
            ignore_case: iglob,
            ..Syntax::default()
        };
        let mut globs = Globs::new(root, syntax);

        let trim = pattern.trim_start();
        let negated = trim.starts_with('!');
        globs.add(trim.trim_start_matches('!'))?;

        Ok(Self::Glob { globs, negated })
    }

    /// Does the entry itself match: its name for a regex, its path for a glob?
    fn leaf(&self, entry: &Entry<'_>) -> bool {
        match self {
            Self::Regex(re) => {
                let name = entry.path.file_name().unwrap_or(entry.path.as_os_str());
                re.is_match(&name.to_string_lossy())
            },
            Self::Glob { globs, negated } => matches(globs, entry.path, false) != *negated,
        }
    }

    /// Does any component of the entry's path below the root, after dropping the last `skip`,
    /// match? A negated glob holds when none does. An entry at depth `d` has `d` components
    /// below the root.
    fn ancestors(&self, entry: &Entry<'_>, skip: usize) -> bool {
        let mut below_root = entry.path.components().rev().take(entry.depth).skip(skip);

        match self {
            Self::Regex(re) => {
                below_root.any(|c| re.is_match(c.as_os_str().to_string_lossy().borrow()))
            },
            Self::Glob { globs, negated } => {
                below_root.any(|c| matches(globs, c.as_ref(), false)) != *negated
            },
        }
    }
}

/// Whether any of `globs` matches the entry at `path`.
fn matches(globs: &Globs, path: &Path, is_dir: bool) -> bool {
    globs.verdict(&Subject::new(path, is_dir)).is_some()
}

/// Decides which walked entries are kept.
pub struct EntryFilter {
    /// With [`Hidden::HideExcept`]: the `--include` globs, which hidden entries must match.
    include: Option<Globs>,
    /// `--pattern` and `--file-type`.
    pattern: Option<(Pattern, file::Type)>,
}

impl EntryFilter {
    /// The filter of the hidden-entry policy and of `--pattern` with `--file-type`; `None` when
    /// it would keep every entry.
    pub fn new(hidden: Hidden, pattern: Option<(Pattern, file::Type)>) -> Option<Self> {
        let include = match hidden {
            Hidden::HideExcept(include) => Some(include),
            Hidden::Show | Hidden::Hide => None,
        };

        if include.is_none() && pattern.is_none() {
            return None;
        }

        Some(Self { include, pattern })
    }

    /// Whether `entry` is kept (and, for a directory, descended into). With `--file-type dir`, an
    /// entry is kept when it or a directory above it (below the root) matches. Otherwise
    /// directories are always kept, since matched files are bridged back to the root through
    /// them; empty directories are pruned later by [`Tree`].
    ///
    /// [`Tree`]: crate::tree::Tree
    pub(super) fn keep(&self, entry: &Entry<'_>) -> bool {
        let kind = entry.kind;

        if let Some(include) = &self.include
            && entry.hidden
            && !matches(include, entry.path, kind.is_dir())
        {
            return false;
        }

        let Some((pattern, file_type)) = &self.pattern else {
            return true;
        };

        match file_type {
            file::Type::Dir => pattern.ancestors(entry, usize::from(!kind.is_dir())),
            _ if kind.is_dir() => true,
            file::Type::File if !kind.is_file() => false,
            file::Type::Link if !kind.is_symlink() => false,
            _ => pattern.leaf(entry),
        }
    }
}
