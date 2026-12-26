//! Per-directory ignore rules, adapted from `dir.rs` of the `ignore` crate (0.4.33, by Andrew
//! Gallant, dual-licensed Unlicense OR MIT), so that the custom walker in [`super`] applies the
//! `.gitignore`, `.ignore`, `.git/info/exclude`, global gitignore, `--exclude` and hidden-file
//! precedence of that crate's walker. Each directory lists all ignore files that apply to its
//! entries, and one without its own shares the rules of its parent.
//!
//! What cannot be read of an ignore file is left out, and so are lines that do not parse.

use super::glob::{Globs, Subject, Syntax};
use crate::fs::stat::{Kind, Stat};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// Which kinds of rules apply. `.ignore` files, the ignore files of the root's ancestors and
/// `.git/info/exclude` always do, and git rules only inside a git (or jj) repository.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Skip hidden entries unless a rule whitelists them.
    pub hidden: bool,
    /// Read `.gitignore` files and git's global gitignore.
    pub respect_ignore: bool,
}

impl Options {
    pub const fn new(hidden: bool, respect_ignore: bool) -> Self {
        Self {
            hidden,
            respect_ignore,
        }
    }
}

/// Device and inode numbers of a directory.
#[cfg(fd_walk)]
pub type Ident = (u64, u64);

/// A directory descriptor to read ignore files relative to (with the descriptor-based walk of
/// Linux and macOS), so that they are found below paths longer than `PATH_MAX` too. Elsewhere
/// it is always `None`.
pub type OpenDir = Option<i32>;

/// Ignore rules for the entries of one directory.
#[derive(Clone, Debug)]
pub struct Rules {
    inner: Arc<Inner>,
}

/// What every directory of one walk shares.
#[derive(Debug)]
struct Common {
    opts: Options,
    /// Entries that match any of these globs are ignored.
    exclusions: Globs,
    /// The text of git's global gitignore, read when a repository is first seen.
    global_gitignore: OnceLock<Vec<u8>>,
}

#[derive(Debug)]
struct Inner {
    common: Arc<Common>,
    /// The directory, for the loop check of the path-based walk.
    #[cfg(not(fd_walk))]
    dir: PathBuf,
    /// Device and inode of `dir`, for symlink loop detection; `None` if unknown.
    #[cfg(fd_walk)]
    ident: Option<Ident>,
    /// The rules of the parent directory, for the loop check.
    parent: Option<Arc<Self>>,
    /// Whether this directory is above the root.
    is_ancestor: bool,
    /// The `.ignore` files of this directory and of those above it, the nearest first.
    ignore_files: Vec<Arc<Globs>>,
    /// Git's files, which apply after the `.ignore` files: the `.gitignore` files from this
    /// directory up to the root of its repository, the repository's `info/exclude` and the global
    /// gitignore.
    git_files: Vec<Arc<Globs>>,
    /// Whether this directory or one above it contains `.git` (or `.jj`).
    in_repository: bool,
}

/// Which ignore-relevant names a directory listing contains, so that ignore files are only
/// opened when present.
#[derive(Clone, Copy, Debug, Default)]
pub struct Found {
    pub has_ignore: bool,
    pub has_git_ignore: bool,
    pub has_git_dir: bool,
    pub has_jj_dir: bool,
}

impl Found {
    /// Every name present, so that every ignore file is probed on disk.
    pub const ALL: Self = Self {
        has_ignore: true,
        has_git_ignore: true,
        has_git_dir: true,
        has_jj_dir: true,
    };

    /// Whether the directory `dir` has any of the names that [`Found::note`] notes.
    pub fn any_in(dir: &Path, fd: OpenDir) -> bool {
        [".ignore", ".gitignore", ".git", ".jj"]
            .iter()
            .any(|name| kind_in(dir, fd, name).is_some())
    }

    pub fn note(&mut self, name: &OsStr) {
        match name.as_encoded_bytes() {
            b".ignore" => self.has_ignore = true,
            b".gitignore" => self.has_git_ignore = true,
            b".git" => self.has_git_dir = true,
            b".jj" => self.has_jj_dir = true,
            _ => {},
        }
    }
}

impl Rules {
    /// The rules before any directory is added.
    pub fn root(opts: Options, exclusions: Globs) -> Self {
        Self {
            inner: Arc::new(Inner {
                common: Arc::new(Common {
                    opts,
                    exclusions,
                    global_gitignore: OnceLock::new(),
                }),
                #[cfg(not(fd_walk))]
                dir: PathBuf::new(),
                #[cfg(fd_walk)]
                ident: None,
                parent: None,
                is_ancestor: true,
                ignore_files: vec![],
                git_files: vec![],
                in_repository: false,
            }),
        }
    }

    /// Adds the rules of every ancestor of `root`, the directory the walk starts at (canonical,
    /// as `erd` gives it, so that ancestors are the real ones). Only valid on [`Rules::root`].
    pub fn add_parents(&self, root: &Path) -> Self {
        let parents: Vec<&Path> = root.ancestors().skip(1).collect();

        parents.iter().rev().fold(self.clone(), |rules, parent| {
            rules.child(parent, Found::ALL, None, None, true)
        })
    }

    /// The rules of child directory `dir`, given which ignore files its listing contains (with
    /// [`Found::ALL`] they are probed on disk). A directory whose files add nothing shares the
    /// rules of its parent, unless `own_rules` asks for rules of its own (symlink loop detection
    /// lists the walked directories). The metadata `stat` identifies the directory for loop
    /// detection; `fd` is its open descriptor.
    pub fn add_child(
        &self,
        dir: &Path,
        found: Found,
        own_rules: bool,
        stat: Option<&Stat>,
        fd: OpenDir,
    ) -> Self {
        let adds_rules = found.has_ignore
            || found.has_git_dir
            || found.has_jj_dir
            || found.has_git_ignore && self.inner.in_repository;

        if adds_rules || own_rules {
            self.child(dir, found, stat, fd, false)
        } else {
            self.clone()
        }
    }

    fn child(
        &self,
        dir: &Path,
        found: Found,
        stat: Option<&Stat>,
        fd: OpenDir,
        is_ancestor: bool,
    ) -> Self {
        // Loops are found by path elsewhere.
        #[cfg(not(fd_walk))]
        let _ = stat;

        let outer = &*self.inner;
        let respect_ignore = outer.common.opts.respect_ignore;

        let git = if found.has_git_dir {
            kind_in(dir, fd, ".git")
        } else {
            None
        };
        // As in the `ignore` crate, a directory above the root only counts as a repository when
        // `.gitignore` files are read, though walked directories count either way.
        let has_git = (respect_ignore || !is_ancestor)
            && (git.is_some() || found.has_jj_dir && kind_in(dir, fd, ".jj").is_some());
        let in_repository = has_git || outer.in_repository;

        let mut ignore_files = vec![];
        if found.has_ignore {
            ignore_files.extend(read(dir, || open_in(dir, fd, ".ignore")));
        }
        ignore_files.extend_from_slice(&outer.ignore_files);

        let mut git_files = vec![];
        if found.has_git_ignore && in_repository && respect_ignore {
            git_files.extend(read(dir, || open_in(dir, fd, ".gitignore")));
        }
        if has_git {
            git_files.extend(git.and_then(|git| {
                if git.is_file() {
                    let git_dir = resolve_git_commondir(dir, fd)?;
                    read(dir, || File::open(git_dir.join("info/exclude")))
                } else {
                    read(dir, || open_in(dir, fd, ".git/info/exclude"))
                }
            }));
            if respect_ignore {
                let text = outer.common.global_gitignore.get_or_init(|| {
                    global_gitignore()
                        .and_then(|path| fs::read(path).ok())
                        .unwrap_or_default()
                });
                git_files.extend(read(dir, || Ok(text.as_slice())));
            }
        } else {
            git_files.extend_from_slice(&outer.git_files);
        }

        Self {
            inner: Arc::new(Inner {
                common: Arc::clone(&outer.common),
                #[cfg(not(fd_walk))]
                dir: dir.to_path_buf(),
                #[cfg(fd_walk)]
                ident: stat.map(|stat| (stat.dev, stat.ino)),
                parent: Some(Arc::clone(&self.inner)),
                is_ancestor,
                ignore_files,
                git_files,
                in_repository,
            }),
        }
    }

    /// Whether the entry at `path`, a child of the directory these rules belong to, is skipped.
    /// `is_hidden` is only called when no rule decides.
    pub fn is_ignored(&self, path: &Path, is_dir: bool, is_hidden: impl FnOnce() -> bool) -> bool {
        let Inner {
            common,
            ignore_files,
            git_files,
            ..
        } = &*self.inner;

        if !(common.exclusions.is_empty() && ignore_files.is_empty() && git_files.is_empty()) {
            let entry = Subject::new(path, is_dir);

            if common.exclusions.verdict(&entry).is_some() {
                return true;
            }

            let mut files = ignore_files.iter().chain(git_files);
            if let Some(is_ignored) = files.find_map(|globs| globs.verdict(&entry)) {
                return is_ignored;
            }
        }

        common.opts.hidden && is_hidden()
    }

    fn parents(&self) -> impl Iterator<Item = &Inner> {
        std::iter::successors(Some(self.inner.as_ref()), |inner| inner.parent.as_deref())
    }

    /// Whether the directory `target`, the target of the followed symlink at `path`, is the
    /// directory these rules were built for or one of its walked ancestors (not the ancestors of
    /// the root). The descriptor-based walk compares device and inode numbers, so it works at any
    /// depth; elsewhere the directories are opened by path.
    pub fn is_loop(&self, path: &Path, target: &Stat) -> bool {
        let mut walked = self.parents().take_while(|ig| !ig.is_ancestor);

        #[cfg(fd_walk)]
        {
            let _ = path;
            walked.any(|ig| ig.ident == Some((target.dev, target.ino)))
        }

        #[cfg(not(fd_walk))]
        {
            use crate::fs::inode::identity;

            let _ = target;
            let Some(child) = identity(path) else {
                // Upstream reports the error, which drops the entry.
                return true;
            };

            walked.any(|ig| identity(&ig.dir).is_none_or(|ancestor| ancestor == child))
        }
    }
}

/// Opens the file `name` (a relative path) of `dir`: relative to its descriptor `fd` if there is
/// one, else by path.
fn open_in(dir: &Path, fd: OpenDir, name: &str) -> io::Result<File> {
    #[cfg(fd_walk)]
    if let Some(dir) = fd {
        use crate::fs::at::{self, At};

        return at::with_cstr(name.as_bytes(), |name| at::open_file(At { dir, name }));
    }

    let _ = fd;
    File::open(dir.join(name))
}

/// The type of `name` in `dir`, following a symlink; `None` if it does not exist.
fn kind_in(dir: &Path, fd: OpenDir, name: &str) -> Option<Kind> {
    #[cfg(fd_walk)]
    if let Some(dir) = fd {
        use crate::fs::{
            at::{self, At},
            stat::Fields,
        };

        return at::with_cstr(name.as_bytes(), |name| {
            at::stat_at(At { dir, name }, true, Fields::default())
        })
        .ok()
        .map(|stat| stat.kind);
    }

    let _ = fd;
    dir.join(name)
        .metadata()
        .ok()
        .map(|md| Kind::from(md.file_type()))
}

/// The rules for what is below `dir` from the ignore file that `open` opens, if it has any.
fn read<R: Read>(dir: &Path, open: impl FnOnce() -> io::Result<R>) -> Option<Arc<Globs>> {
    let mut text = vec![];
    let _ = open().ok()?.read_to_end(&mut text);
    let text = String::from_utf8_lossy(&text);

    let syntax = Syntax {
        unclosed_class: true,
        ..Syntax::default()
    };
    let mut globs = Globs::new(dir, syntax);
    // Git skips a byte order mark too.
    for line in text.trim_start_matches('\u{feff}').lines() {
        let _ = globs.add(line);
    }

    (!globs.is_empty()).then(|| Arc::new(globs))
}

/// Where git's global gitignore is: the `core.excludesFile` of the first git configuration that has
/// one, or git's default.
fn global_gitignore() -> Option<PathBuf> {
    let var = |name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let home = env::home_dir();
    let config_home =
        var("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|home| home.join(".config")));

    [
        var("GIT_CONFIG_GLOBAL"),
        home.as_ref().map(|home| home.join(".gitconfig")),
        config_home.as_ref().map(|dir| dir.join("git/config")),
        Some(var("GIT_CONFIG_SYSTEM").unwrap_or_else(|| "/etc/gitconfig".into())),
    ]
    .into_iter()
    .flatten()
    .filter_map(|path| fs::read(path).ok())
    .find_map(|config| excludes_file(&String::from_utf8_lossy(&config), home.as_deref()))
    .or_else(|| Some(config_home?.join("git/ignore")))
}

/// The first `excludesFile` in a git configuration.
fn excludes_file(config: &str, home: Option<&Path>) -> Option<PathBuf> {
    let value = config.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("excludesfile")
            .then_some(value.trim())
    })?;
    let value = match value.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => value.split(['#', ';']).next()?.trim_end(),
    };

    match (value.strip_prefix("~/"), home) {
        (Some(path), Some(home)) => Some(home.join(path)),
        _ => (!value.is_empty()).then(|| value.into()),
    }
}

/// The `GIT_COMMON_DIR` of the worktree at `dir`, whose `.git` is a file, which may hold
/// `info/exclude`.
fn resolve_git_commondir(dir: &Path, fd: OpenDir) -> Option<PathBuf> {
    let first_line = |file: io::Result<File>| -> Option<String> {
        io::BufReader::new(file.ok()?).lines().next()?.ok()
    };

    let dot_git_line = first_line(open_in(dir, fd, ".git"))?;
    let real_git_dir = PathBuf::from(dot_git_line.strip_prefix("gitdir: ")?);
    let commondir_line = first_line(File::open(real_git_dir.join("commondir")))?;

    Some(if commondir_line.starts_with('.') {
        real_git_dir.join(commondir_line)
    } else {
        PathBuf::from(commondir_line)
    })
}
