//! Per-directory ignore rules, adapted from `dir.rs` of the [`ignore`] crate (0.4.33, by Andrew
//! Gallant, dual-licensed Unlicense OR MIT), so that the custom walker in [`super`] applies the
//! exact `.gitignore`, `.ignore`, `.git/info/exclude`, global gitignore, override and hidden-file
//! precedence of [`ignore::WalkParallel`]. The rules are a persistent linked list: each directory
//! points at the rules of its parent, so workers share them without locks.
//!
//! Differences from upstream: the type matcher, explicit ignore files and custom ignore file names
//! are dropped (`erd` never sets them), and errors while reading ignore files are dropped, keeping
//! the rules read before them. An ignore file with many wildcards becomes several `Gitignore`s
//! ([`Matcher`]). Matching only answers "ignored" or "not ignored".

use crate::fs::stat::{Kind, Stat};
use ignore::{
    Match,
    gitignore::{Gitignore, GitignoreBuilder, gitconfig_excludes_path},
    overrides::Override,
};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, BufRead},
    mem,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// Which kinds of rules apply. Of the options `erd` passes to [`ignore::WalkBuilder`], only
/// these vary: `.ignore` files, the ignore files of the root's ancestors and
/// `.git/info/exclude` always apply, and git rules only inside a git (or jj) repository.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Skip hidden entries unless a rule whitelists them.
    pub hidden: bool,
    /// Read `.gitignore` files and git's global gitignore.
    pub respect_ignore: bool,
}

impl Options {
    /// The defaults of [`ignore::WalkBuilder`] with `git_ignore` and `git_global` set to
    /// `respect_ignore`, as `erd` sets them; `ignore` and `git_exclude` stay on.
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

/// Ignore rules for one directory and, through `parent`, all of its ancestors.
#[derive(Clone, Debug)]
pub struct Rules {
    inner: Arc<Inner>,
}

/// What every directory of one walk shares.
#[derive(Debug)]
struct Common {
    overrides: Override,
    /// Git's global gitignore, read when a repository is first seen: building it compiles a
    /// regular expression, which a walk outside any repository never needs.
    git_global: OnceLock<Matcher>,
    /// Anchors the global gitignore; without it the global gitignore is not used.
    cwd: Option<PathBuf>,
}

impl Common {
    fn git_global(&self, opts: Options) -> &Matcher {
        self.git_global.get_or_init(|| match &self.cwd {
            Some(cwd) if opts.respect_ignore => gitconfig_excludes_path()
                .filter(|path| path.is_file())
                .map_or_else(Matcher::default, |path| {
                    Matcher::read(cwd, || File::open(path))
                }),
            _ => Matcher::default(),
        })
    }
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
    parent: Option<Arc<Self>>,
    is_absolute_parent: bool,
    ignore_matcher: Matcher,
    git_ignore_matcher: Matcher,
    git_exclude_matcher: Matcher,
    /// Whether this directory contains `.git` (or `.jj`).
    has_git: bool,
    /// Whether this directory or an ancestor contains `.git` (or `.jj`).
    any_git: bool,
    /// Whether the `.ignore` matcher of this directory or an ancestor is non-empty.
    any_ignore: bool,
    /// Whether a gitignore or exclude matcher of this directory or an ancestor is non-empty.
    /// When neither this nor `any_ignore` is set (and there is no global gitignore to apply),
    /// no ignore file can decide, so matching skips the walk up the ancestors.
    any_git_matcher: bool,
    opts: Options,
}

impl Inner {
    /// Sets the derived flags from this directory's own matchers and its parent.
    fn derive(mut self) -> Self {
        let parent = self.parent.as_deref();
        self.any_git = self.has_git || parent.is_some_and(|p| p.any_git);
        self.any_ignore = !self.ignore_matcher.is_empty() || parent.is_some_and(|p| p.any_ignore);
        self.any_git_matcher = !self.git_ignore_matcher.is_empty()
            || !self.git_exclude_matcher.is_empty()
            || parent.is_some_and(|p| p.any_git_matcher);
        self
    }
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
    /// The rules before any directory is added. `cwd` anchors the global gitignore; without it
    /// the global gitignore is not used.
    pub fn root(opts: Options, overrides: Override, cwd: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Inner {
                common: Arc::new(Common {
                    overrides,
                    git_global: OnceLock::new(),
                    cwd,
                }),
                #[cfg(not(fd_walk))]
                dir: PathBuf::new(),
                #[cfg(fd_walk)]
                ident: None,
                parent: None,
                is_absolute_parent: true,
                ignore_matcher: Matcher::default(),
                git_ignore_matcher: Matcher::default(),
                git_exclude_matcher: Matcher::default(),
                has_git: false,
                any_git: false,
                any_ignore: false,
                any_git_matcher: false,
                opts,
            }),
        }
    }

    /// Adds the rules of every ancestor of `root`, the directory the walk starts at (canonical,
    /// as `erd` gives it, so that ancestors are the real ones). Only valid on [`Rules::root`].
    pub fn add_parents(&self, root: &Path) -> Self {
        let opts = self.inner.opts;
        let parents: Vec<&Path> = root.ancestors().skip(1).collect();

        let mut rules = self.clone();
        for parent in parents.into_iter().rev() {
            let mut inner = rules.child_inner(parent, Found::ALL, None, None);
            inner.is_absolute_parent = true;
            // `child_inner` already looked for `.git` and `.jj`. As upstream does, an ancestor
            // of the root only counts as a repository when `.gitignore` files are read, though
            // walked directories count either way.
            inner.has_git = opts.respect_ignore && inner.has_git;

            rules = Self {
                inner: Arc::new(inner.derive()),
            };
        }

        rules
    }

    /// The rules of child directory `dir`, given which ignore files its listing contains (with
    /// [`Found::ALL`] they are probed on disk). A directory without ignore files shares the
    /// rules of its parent, unless `own_rules` asks for rules of its own (symlink loop detection
    /// lists the walked directories) or the parent is an ancestor of the root. The metadata
    /// `stat` identifies the directory for loop detection; `fd` is its open descriptor.
    pub fn add_child(
        &self,
        dir: &Path,
        found: Found,
        own_rules: bool,
        stat: Option<&Stat>,
        fd: OpenDir,
    ) -> Self {
        let no_files =
            !found.has_ignore && !found.has_git_ignore && !found.has_git_dir && !found.has_jj_dir;

        if no_files && !own_rules && !self.inner.is_absolute_parent {
            return self.clone();
        }

        Self {
            inner: Arc::new(self.child_inner(dir, found, stat, fd).derive()),
        }
    }

    fn child_inner(&self, dir: &Path, found: Found, stat: Option<&Stat>, fd: OpenDir) -> Inner {
        // Loops are found by path elsewhere.
        #[cfg(not(fd_walk))]
        let _ = stat;

        let opts = self.inner.opts;

        let git_type = if found.has_git_dir {
            kind_in(dir, fd, ".git")
        } else {
            None
        };
        let has_jj = found.has_jj_dir && kind_in(dir, fd, ".jj").is_some();
        let has_git = git_type.is_some() || has_jj;

        let ignore_matcher = if found.has_ignore {
            Matcher::read(dir, || open_in(dir, fd, ".ignore"))
        } else {
            Matcher::default()
        };

        let git_ignore_matcher = if opts.respect_ignore && found.has_git_ignore {
            Matcher::read(dir, || open_in(dir, fd, ".gitignore"))
        } else {
            Matcher::default()
        };

        let git_exclude_matcher = if found.has_git_dir {
            if git_type.is_some_and(Kind::is_file) {
                resolve_git_commondir(dir, fd).map_or_else(Matcher::default, |git_dir| {
                    Matcher::read(dir, || File::open(git_dir.join("info/exclude")))
                })
            } else {
                Matcher::read(dir, || open_in(dir, fd, ".git/info/exclude"))
            }
        } else {
            Matcher::default()
        };

        Inner {
            common: Arc::clone(&self.inner.common),
            #[cfg(not(fd_walk))]
            dir: dir.to_path_buf(),
            #[cfg(fd_walk)]
            ident: stat.map(|stat| (stat.dev, stat.ino)),
            parent: Some(Arc::clone(&self.inner)),
            is_absolute_parent: false,
            ignore_matcher,
            git_ignore_matcher,
            git_exclude_matcher,
            has_git,
            any_git: false,
            any_ignore: false,
            any_git_matcher: false,
            opts,
        }
    }

    /// Whether the entry at `path`, a child of the directory these rules belong to, is skipped.
    /// `is_hidden` is only called when no rule decides.
    pub fn is_ignored(&self, path: &Path, is_dir: bool, is_hidden: impl FnOnce() -> bool) -> bool {
        let m = self.matched(path, is_dir);

        if m.is_none() {
            return self.inner.opts.hidden && is_hidden();
        }

        m.is_ignore()
    }

    fn matched(&self, path: &Path, is_dir: bool) -> Match<()> {
        let path = strip_prefix("./", path).unwrap_or(path);

        if !self.inner.common.overrides.is_empty() {
            let m = self
                .inner
                .common
                .overrides
                .matched(path, is_dir)
                .map(|_| ());
            if !m.is_none() {
                return m;
            }
        }

        let opts = self.inner.opts;

        // With every matcher that can apply empty, `matched_ignore` is `Match::None`. Git
        // matchers only apply inside a repository.
        if self.inner.any_ignore
            || self.inner.any_git
                && (self.inner.any_git_matcher || !self.inner.common.git_global(opts).is_empty())
        {
            let m = self.matched_ignore(path, is_dir);
            if m.is_ignore() || m.is_whitelist() {
                return m;
            }
        }

        Match::None
    }

    fn parents(&self) -> impl Iterator<Item = &Inner> {
        std::iter::successors(Some(self.inner.as_ref()), |inner| inner.parent.as_deref())
    }

    fn matched_ignore(&self, path: &Path, is_dir: bool) -> Match<()> {
        let mut m_ignore = Match::None;
        let mut m_gi = Match::None;
        let mut m_gi_exclude = Match::None;

        let any_git = self.inner.any_git;
        let mut saw_git = false;

        let mut visit = |ig: &Inner, path: &Path| {
            if m_ignore.is_none() {
                m_ignore = ig.ignore_matcher.matched(path, is_dir);
            }
            if any_git && !saw_git && m_gi.is_none() {
                m_gi = ig.git_ignore_matcher.matched(path, is_dir);
            }
            if any_git && !saw_git && m_gi_exclude.is_none() {
                m_gi_exclude = ig.git_exclude_matcher.matched(path, is_dir);
            }
            saw_git = saw_git || ig.has_git;
        };

        for ig in self.parents().take_while(|ig| !ig.is_absolute_parent) {
            visit(ig, path);
        }

        // Upstream matches the ancestors of the root against `path` rewritten relative to the
        // topmost walked directory and joined onto the canonical root. The walk starts at the
        // canonical root, so the rewrite gives `path` back.
        for ig in self.parents().skip_while(|ig| !ig.is_absolute_parent) {
            visit(ig, path);
        }

        let m_global = if any_git {
            self.inner
                .common
                .git_global(self.inner.opts)
                .matched(path, is_dir)
        } else {
            Match::None
        };

        m_ignore.or(m_gi).or(m_gi_exclude).or(m_global)
    }

    /// Whether the directory `target`, the target of the followed symlink at `path`, is the
    /// directory these rules were built for or one of its walked ancestors (not the ancestors of
    /// the root). The descriptor-based walk compares device and inode numbers, so it works at any
    /// depth; elsewhere the directories are opened by path.
    pub fn is_loop(&self, path: &Path, target: &Stat) -> bool {
        let mut walked = self.parents().take_while(|ig| !ig.is_absolute_parent);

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

/// Lines with more `{` than this are skipped: `regex` refuses some patterns with groups nested 82
/// deep, and `globset` overflows the stack at a few thousand, since it calls itself for each.
const MAX_GROUPS: usize = 80;

/// How many lines with wildcards share a matcher. The memory that `globset` takes for them can grow
/// with the square of their number: 3000 lines took gigabytes in each thread.
const RUN: usize = 100;

/// A file with more matchers than this is not applied. Together they take up to 5 KB for each line
/// and thread.
const MAX_RUNS: usize = 200;

/// The rules of one ignore file, in runs of its lines; most files are a single run.
#[derive(Debug, Default)]
struct Matcher(Vec<Gitignore>);

impl Matcher {
    /// The rules for files below `dir` from the file `open` opens, if it exists. Like
    /// [`GitignoreBuilder::add`], it yields whatever rules were read before an I/O or syntax error.
    fn read(dir: &Path, open: impl FnOnce() -> io::Result<File>) -> Self {
        let Ok(file) = open() else {
            return Self::default();
        };
        let mut runs = vec![];
        let mut run = GitignoreBuilder::new(dir);
        let mut wildcards = 0;

        for (i, line) in io::BufReader::new(file).lines().enumerate() {
            let Ok(line) = line else {
                break;
            };

            // Match Git's handling of files that begin with the Unicode BOM.
            let line = if i == 0 {
                line.trim_start_matches('\u{feff}')
            } else {
                &line
            };

            if line.contains(['*', '?', '[', '{']) {
                if line.matches('{').count() > MAX_GROUPS {
                    continue;
                }
                if wildcards == RUN {
                    runs.push(mem::replace(&mut run, GitignoreBuilder::new(dir)));
                    if runs.len() == MAX_RUNS {
                        return Self::default();
                    }
                    wildcards = 0;
                }
                wildcards += 1;
            }

            let _ = run.add_line(None, line);
        }
        runs.push(run);

        Self(
            runs.iter()
                .filter_map(|run| run.build().ok())
                .filter(|run| !run.is_empty())
                .collect(),
        )
    }

    const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What the last line that matches `path` says about it.
    fn matched(&self, path: &Path, is_dir: bool) -> Match<()> {
        self.0
            .iter()
            .rev()
            .map(|run| run.matched(path, is_dir).map(|_| ()))
            .find(|m| !m.is_none())
            .unwrap_or(Match::None)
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

/// `path` without `prefix`, compared as bytes on Unix as upstream does.
fn strip_prefix<'a, P: AsRef<Path> + ?Sized>(prefix: &'a P, path: &'a Path) -> Option<&'a Path> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        let prefix = prefix.as_ref().as_os_str().as_bytes();
        let bytes = path.as_os_str().as_bytes();

        bytes
            .strip_prefix(prefix)
            .map(|rest| Path::new(OsStr::from_bytes(rest)))
    }

    #[cfg(not(unix))]
    {
        path.strip_prefix(prefix).ok()
    }
}
