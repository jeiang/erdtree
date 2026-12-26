# Change Log
All notable changes to this project will be documented in this file.
 
This project adheres to [Semantic Versioning](http://semver.org/).

## [Unreleased]

### Performance
- The filesystem walk, tree assembly and output are rewritten for speed; output is unchanged except as listed below. Measured on 4 CPU cores with a warm cache: 48,000 entries 0.16 s to 0.06 s, 974,000 small files 3.1 s to 0.85 s (cold cache 8.1 s to 3.1 s). Entries are stat'ed relative to their open directory instead of by full path, workers no longer send each entry through a channel, the tree is stored as flat arrays instead of a node arena, and rows are formatted in parallel and streamed to stdout.
- A second pass brings the walk to one `statx` per entry and one `openat`/`close` plus `getdents64` per directory on Linux, with no per-entry allocation, and moves most remaining work off the main thread. Measured on 4 CPU cores with a warm cache against 4.0.0: 1M small files 1.09 s to 0.79 s (`-l` 2.02 s to 0.99 s, `-y flat` 1.51 s to 0.85 s), 200,000 files in one directory 0.90 s to 0.23 s, `/nix/store` 0.45 s to 0.24 s, `-d line` up to 3.5x faster. Details:
  - Linux: directories are opened relative to their parent's descriptor and read with `getdents64`; symlink targets, extended attributes (`listxattrat` on Linux 6.13+), line and word counts use the directory descriptor instead of the full path.
  - Large directories (and, for `-d line`/`-d word`, any directory) are shared between threads.
  - Linux: when the cache is cold, the walk adds threads while it waits on the file system (up to 8 times `--threads`, at most 64), unless `--threads` is set explicitly. Tiny trees start no extra threads.
  - Sorting uses precomputed keys and all threads; `--level` limits sorting and ordering to the shown levels; column widths, path building for flat layouts, the long view's times, permissions and owners, and human-readable sizes are computed without per-row allocation.
- macOS: directories are read with `getattrlistbulk` (names and metadata in one call per batch, instead of `readdir` plus one `lstat` per entry) relative to their parent's descriptor; the default thread count is the number of performance cores, since more threads multiply kernel time on APFS; and the binary links only `libSystem` (start-up 4.5 ms to 3.0 ms). Measured on an Apple silicon Mac (5 performance cores) with a warm cache over 55 scenarios with unchanged output: mean speedup 1.64x on the held-out scenarios; for example 88,000 crate sources 177 ms to 94 ms, 64,000 entries in small directories 234 ms to 130 ms, `-d word` over 45,000 small files 1.64 s to 0.39 s, a 27-entry tree 4.4 ms to 3.4 ms.
- macOS: the long view (`--long`) looks up extended attributes only of files whose listing does not already rule them out: 45,000 entries with a warm cache 45 ms to 33 ms.
- With several threads, a large directory (more than about 2,000 entries, on macOS 16,000) is visited while it is still being listed: 100,000 files in one directory with a warm cache 91 ms to 59 ms on macOS, 33 ms to 21 ms on Linux.
- Release binaries are built with fat link-time optimization and stripped: 4.6 MB to 2.3 MB on macOS, 5.6 MB to 3.1 MB on Linux. They abort on a panic, after restoring the terminal.
- Linux: with many threads, the walk no longer stops for milliseconds while the kernel enlarges its table of open files: 88,000 crate sources with `--threads 48` and a warm cache 20 ms to 14 ms.
- Linux: on ext4, Btrfs and tmpfs, a directory is no longer read once more just to find its end: 20,000 small directories with a warm cache 26 ms to 23 ms, 84,000 crate sources 24 ms to 22 ms.
- The musl builds use the mimalloc allocator, since threads wait for each other in that of musl: 84,000 crate sources with 8 threads and a warm cache 33 ms to 23 ms, 20,000 small directories 30 ms to 24 ms.
- Ignore files and globs are matched by `erd` itself instead of the `ignore` crate. Measured on 8 CPU cores with a warm cache: the Linux kernel tree (97,000 entries, 394 `.gitignore` files) 28 ms to 22 ms, with `--glob -p '*.h'` 17 ms to 11 ms, a repository of 120 entries 1.1 ms to 0.9 ms.

### Changed
- An inode reached more than once (hard links, or a directory reached again through `--follow`) now always counts towards the directory of the entry not reached through a symlink, then of the entry with the least path. Before, the directory that got the size depended on the order in which directories were read. Totals are unchanged.
- Entries that tie in a size or time sort are ordered by name; before, their order depended on the order in which directories were read.
- The progress indicator no longer shows "Preparing output..."; output is streamed as soon as the walk finishes.
- `--threads 0` now means the default thread count (the available CPU cores, at most the performance cores on macOS) and applies to output too; before, it meant every available core and output was formatted on one thread.
- `--color force` now colors even when `NO_COLOR` is set, as <https://no-color.org> asks of command-line arguments and configuration; before, a non-empty `NO_COLOR` turned color off in every mode. `NO_COLOR` still turns off the default `--color auto`.
- With `--icons`, directories named like an entry of the name icons (`.git`, `.github`, `.vscode`, `node_modules`, `bin`, `lib`, …) show that icon instead of the folder icon.

### Removed
- The `ctime` alias of `--time create` and the `ctime`/`rctime` aliases of `--sort create`/`rcreate`: `ctime` conventionally means the change time, but these read the creation (birth) time.
- The legacy `.erdtreerc` config file (deprecated since 3.x) and `$ERDTREE_CONFIG_PATH` are no longer read; an existing `.erdtreerc` is silently ignored. Move its options to `.erdtree.toml`.

### Bug Fixes
- An ignore file with 3,000 or more lines with wildcards could take gigabytes of memory in every thread, and one with about 12,000 was left out. Such files now apply whatever their length, with little memory: 20,000 such lines on 20,000 files take 26 ms and 17 MB.
- A line of an ignore file with groups (`{a,b}`) nested very deeply switched off the whole file, and with thousands of levels it crashed `erd`. It now applies like any other line.
- Ignore files now mean what they mean to git in more cases: `[!a]` and other classes no longer match a `/`, a line with only `!` no longer shows again what the lines above it ignore, and a line that is not UTF-8, such as a comment in Latin-1, no longer switches off the lines below it.
- The global gitignore now starts at the root of each repository, as in git; before, a glob such as `/build` in it started at the working directory. It is also found when the path in `core.excludesFile` has spaces or a comment behind it.
- `--disk-usage line` and `word` never finished on a symlink to a FIFO without a writer, or to a device without an end such as `/dev/zero`. Of symlinks only those to regular files are read now; the others show `-`.
- With a config file, an option value or a directory that starts with `-` lost its meaning: `--pattern=-a` failed with `unexpected argument '-a'`, and `erd -- -x` walked the current directory with `--one-file-system`. Both now behave as without a config.
- The default `--time-format` showed the two-digit ISO week year, so a file modified on 30 December 2024 showed `25`. It now shows the calendar year.
- Directories whose path is longer than `PATH_MAX` are now walked (on Linux and macOS), including their ignore files and `--follow` loop checks; before, they were silently left out.
- Checking for extended attributes in the long view (`--long`) passed the path to `listxattr` without a terminating NUL byte, which could read past the path.
- With `--follow`, a directory reached again through a symlink was counted twice in the totals on file systems where directories have a link count of 1, such as btrfs.
- Ctrl-C now stops `erd` at once with exit status 130, clearing the progress indicator and showing the cursor again. Before, once the progress indicator was shown, the walk ran to the end and `erd` then exited with status 1 and "Terminated erdtree...".
- With `--unit si` and without `--human`, the `-` shown for entries without a size (FIFOs, sockets, devices) was one column narrower than the sizes, misaligning the tree.
- `--pattern` with `--file-type dir` matched directories above the root too, so a root inside a matching directory (e.g. `erd -p 'dream.*' -t dir dreamroot/foo`) showed every entry. Only directories below the root are matched now.
- The long view (`--long`) panicked on an entry whose file type it did not know; it now shows `?` as the type, as `ls` does.
- Error messages for invalid config values and for terminal I/O errors of the progress indicator no longer start with a stray `#` (e.g. `'#level' is required to be…` is now `'level' is required to be…`).
- With `--follow`, the link colour of the branches below a followed directory leaked into rows after its subtree: in the regular layout into the link's ancestors and the rows drawn below them, in the inverted layout into the rows after the link (e.g. its parent's later siblings). It now covers exactly the link and the rows below it.
- With colour, the long view (`--long`) left out the type character of FIFOs and character and block devices (`p`, `c`, `b`), misaligning their rows. They are now shown in yellow, as `exa` shows them.
- With `--icons`, `Makefile`, `GNUmakefile`, `makefile`, `config.ru` and `test.js` got the icon of their extension or the default icon instead of their own, because their entries were looked up as extensions. `Makefile` now shows the same make icon as the other makefiles.
- An empty `NO_COLOR` (`NO_COLOR=`) forced colour on, even with `--color none` or when piped. Only a non-empty `NO_COLOR` counts now, as <https://no-color.org> asks; an empty one is ignored.
- A hard-linked file whose link count changed while `erd` read it (another process adding or removing a link) could count twice in the size totals, because the link count was part of the identity used to find hard links. Only the device and inode number are now.
- In the long view (`--long`), the `-` shown for an entry without the selected timestamp (e.g. `--time create` on a file system that does not record creation times) was padded to 12 columns whatever the `--time-format`, misaligning the rows of the `default`, `iso` and `iso-strict` formats. It now takes the width of the format.
- When every size in the tree was 0 (e.g. only empty files), the size column vanished from the rows without a size (directories, FIFOs, the root) instead of showing `-`, misaligning the tree. They now show `-` in the column.
- An unknown key in `.erdtree.toml` printed its usage line as `Usage: -- [OPTIONS] [DIR]...`; it now reads `Usage: erd [OPTIONS] [DIR]...`.

### Dependencies
- Dropped `crossterm`, `filesize`, `dirs`, `same-file`, `chrono` (unmaintained, RUSTSEC-2026-0543), `config`, `ctrlc` and `ignore` (which the tests still use); 51 crates in the build graph instead of 126. TOML is read with `toml`, times are split into fields by `tz-rs` on every Unix, and the Ctrl-C handler uses `sigaction` or `SetConsoleCtrlHandler`. On Windows the config directory is now read from `%APPDATA%` directly.
- Added `mimalloc` for the musl builds, which now need a C compiler for musl.

### Verification
- The tree algorithms (child lists, pre-order, size totals, hard-link deduplication, `--prune`, `--dirs-only`, `--min-size`) have written specifications that `cargo test` checks for every tree of up to 6 entries at every root position. The walk is tested against the `ignore` crate's walker on handcrafted and randomly generated trees with ignore files, and the globs against those of that crate on random ignore files.

## [4.0.0] - 2026-10-14

First release of the [jeiang/erdtree](https://github.com/jeiang/erdtree) fork of [solidiquis/erdtree](https://github.com/solidiquis/erdtree), which is no longer actively developed. The major version marks changes to existing output and behavior:

- `--layout flat|iflat` sorts globally for size and time sorts, so flat output order changes.
- `--level` only limits what is displayed; use `--traversal-depth` to limit the walk.
- Argument relations and config files are validated on the merged arguments; invalid configs that were silently accepted now fail.
- MSRV is 1.88.
- Releases are published on GitHub only; crates.io, Homebrew, Scoop and NetBSD still ship upstream 3.x.

### Features
- `--min-size <SIZE>` hides entries smaller than `SIZE` (an integer with an optional unit: `B`, `KB`..`PB` or `KiB`..`PiB`, case-insensitive) in the active `--disk-usage` metric; directories are compared by their total size and ancestors of shown entries stay ([upstream #252](https://github.com/solidiquis/erdtree/issues/252)). Totals and the summary file count still cover everything traversed. Units are rejected for line/word/block counts, and the option conflicts with `--suppress-size`. Also available as `min-size` in `.erdtree.toml`.
- `--sort nameci` and `--sort rnameci` sort by file name ignoring case (full Unicode lowercase folding; ties fall back to the case-sensitive name order so output is deterministic) ([upstream #258](https://github.com/solidiquis/erdtree/issues/258)).
- `--traversal-depth <NUM>` limits how deep the filesystem walk goes ([upstream #257](https://github.com/solidiquis/erdtree/issues/257), [#253](https://github.com/solidiquis/erdtree/issues/253), [#69](https://github.com/solidiquis/erdtree/issues/69)). Directory sizes and file counts then only include traversed entries. `--level` stays display-only.
- `--exclude <GLOB>` (repeatable, or `exclude = [...]` in `.erdtree.toml`) skips entries matching a gitignore-style glob during traversal; excluded directories are not descended into and contribute nothing to sizes or counts ([upstream #262](https://github.com/solidiquis/erdtree/issues/262)). `.erdtree.toml` now accepts arrays of strings for repeatable options.
- `--no-report` omits the summary line (`N directories, M files`) and the blank line before it, like `tree --noreport` ([upstream #240](https://github.com/solidiquis/erdtree/issues/240)). Also available as `no-report` in `.erdtree.toml`.
- The TOML config can also be named `erdtree.toml` or `config.toml` inside an `erdtree` config directory (`$XDG_CONFIG_HOME/erdtree/`, `$HOME/.config/erdtree/`, `%APPDATA%\erdtree\`); `.erdtree.toml` is still checked first ([upstream #250](https://github.com/solidiquis/erdtree/issues/250)).
- `-F`/`--classify` appends an `ls -F` style indicator to entry names: `/` directory, `@` symlink, and on Unix `*` executable, `|` FIFO, `=` socket ([upstream #236](https://github.com/solidiquis/erdtree/issues/236)). Also available as `classify` in `.erdtree.toml`.
- `--summarize` prints only one line per root with its total, like `du -s`, and overrides `--level` ([upstream #182](https://github.com/solidiquis/erdtree/issues/182)). With one root it prints the same as `--level 0 --no-report`; with several it leaves out the blank lines between roots. Also available as `summarize` in `.erdtree.toml`.
- `--include <GLOB>` (repeatable, or `include = [...]` in `.erdtree.toml`) shows hidden entries matching a gitignore-style glob without `--hidden`, e.g. `--include .github` ([upstream #188](https://github.com/solidiquis/erdtree/issues/188)). Gitignored entries still need `--no-ignore`.
- `--report-ignored` adds `N ignored` to the summary line: entries in walked directories skipped by hidden, `.gitignore`, `--exclude` or `--no-git` rules, with an ignored directory counted once ([upstream #244](https://github.com/solidiquis/erdtree/issues/244)). Opt-in because it reads each walked directory again; conflicts with `--pattern`. Also available as `report-ignored` in `.erdtree.toml`.
- Several directories can be given (`erd a b`, or a shell glob such as `erd tmp*`); each is shown as its own tree in argument order, separated by a blank line, followed by one combined summary line ([upstream #235](https://github.com/solidiquis/erdtree/issues/235), [#248](https://github.com/solidiquis/erdtree/issues/248)). With `--summarize` each directory gets one line. "No entries to show" is reported only when no tree has entries.

### Bug Fixes
- A missing directory argument is named in the error (`erd: tests/missing: No such file or directory`) instead of only the OS error, and a file argument fails with `erd: <path>: Not a directory` instead of `Failed to compute root node.`
- `--level 0` and `--summarize` print the root even when it has no visible entries (e.g. everything in it is hidden or gitignored) instead of failing with "No entries to show"; this may explain [upstream #263](https://github.com/solidiquis/erdtree/issues/263) (`erd -H -L0 ~/~/`).
- A directory reported twice by the filesystem walk now fails with an error naming the directory instead of panicking in tree assembly ([upstream #260](https://github.com/solidiquis/erdtree/issues/260)); the underlying trigger is still unknown.
- Negated and anchored globs (`--glob --pattern '!lipsum/**'`, or any glob containing a slash) now work when the root is a relative path (the default `.` or e.g. `tests/data`); the glob was previously matched against the relative root while entries are canonical, so it never matched.
- `--layout flat`/`iflat` with `--long --suppress-size` no longer emits three spaces between the long fields and the path; a single separator is used, matching the tree layout.
- `--level 1 --suppress-size` no longer silently limits the walk (which made the summary file count too small); `--level` is display-only. Use `--traversal-depth` for a shallow walk.
- Running without any `.erdtree.toml` no longer fails with "Failed to load .erdtree.toml" (a regression on upstream master after 3.1.2). TOML discovery now checks every documented location in order (`$ERDTREE_TOML_PATH`, `$XDG_CONFIG_HOME/erdtree/.erdtree.toml`, `$XDG_CONFIG_HOME/.erdtree.toml`, `$HOME/.config/erdtree/.erdtree.toml`, `$HOME/.erdtree.toml`); previously the second path of each pair was never tried. A config file that exists but fails to parse is reported as an error.
- Argument relations (`--glob`/`--iglob`/`--file-type` require `--pattern`, `--octal`/`--time`/`--time-format` require `--long`, `--no-git` requires `--hidden`, `--glob` and `--iglob` are exclusive) are validated once on the merged CLI and config arguments, so e.g. `glob = true` in the config now works with `--pattern` on the command line ([upstream #237](https://github.com/solidiquis/erdtree/issues/237)). Config files that fail to parse are reported as config errors instead of exiting from clap directly.
- Errors writing to stdout are no longer ignored: a closed pipe (e.g. `erd | head`) exits quietly with status 0, any other write error prints `erd: <error>` to stderr and exits non-zero. Other fatal errors are prefixed with `erd: `; command-line usage errors keep clap's format (`Usage: erd ...`) and exit status 2.
- `--layout flat|iflat` sorts globally across all entries (including with `--dirs-only`) instead of per directory for size and time sorts; the root stays last (`flat`) or first (`iflat`) ([upstream #224](https://github.com/solidiquis/erdtree/issues/224), based on [#234](https://github.com/solidiquis/erdtree/pull/234)). Name sorts (`name`, `rname`, `nameci`, `rnameci`) keep each directory's contents together, ordered as in the tree layouts. Output of `--layout flat` with the default `--sort` changes accordingly.
- `--layout flat|iflat` no longer prints a blank size column (leading whitespace) when `--suppress-size` is used ([upstream #241](https://github.com/solidiquis/erdtree/issues/241)).
- File names and icons now use the full `LS_COLORS` style (background color and attributes such as underline, not just the foreground) ([upstream #259](https://github.com/solidiquis/erdtree/issues/259)).
- Windows: the `.erdtree.toml` lookup (`$ERDTREE_TOML_PATH`, then `%APPDATA%\erdtree\.erdtree.toml`) now compiles ([upstream #254](https://github.com/solidiquis/erdtree/issues/254)).
- Windows: builds on stable Rust (no more nightly `windows_by_handle`), and hard-link de-duplication now works by querying `GetFileInformationByHandle` via `windows-sys`.
- Owner/group lookup uses the thread-safe `getpwuid_r`/`getgrgid_r` instead of `getpwuid`/`getgrgid` ([upstream #226](https://github.com/solidiquis/erdtree/issues/226), [#179](https://github.com/solidiquis/erdtree/issues/179)).
- The progress indicator restores the cursor on errors and panics and no longer panics on I/O or thread failures ([upstream #260](https://github.com/solidiquis/erdtree/issues/260)).

### Documentation
- `--dir-order` help now states the actual layout-dependent placement (`first`: directories above files in `regular`/`flat`, below files in `inverted`/`iflat`; `last` the opposite). Behavior is unchanged.
- `--threads` help says it defaults to the number of available CPU cores instead of printing this machine's count.
- `--sort` help describes each order the same way, read outward from the root (bottom to top in `regular`/`flat`, top to bottom in `inverted`/`iflat`): `size` lists the largest entries first and `rsize` the smallest; before, both described the same order. Behavior is unchanged.
- The README comparison now covers `eza`, the maintained successor of `exa`, including its `--total-size` option ([upstream #246](https://github.com/solidiquis/erdtree/issues/246)).
- The README "Matching `du` output" command no longer ends in a `--level` without a value.

### Internal
- `--disk-usage line` and `--disk-usage word` stream each file through a fixed 64 KiB buffer (with incremental UTF-8 validation) instead of reading whole files into memory; results, including non-UTF-8 files being skipped, are unchanged. Peak memory no longer scales with file size times walker threads.
- MSRV is now 1.88 and the crate uses the 2024 edition.
- Replaced the unmaintained `ansi_term` ([RUSTSEC-2021-0139](https://rustsec.org/advisories/RUSTSEC-2021-0139)) with `nu-ansi-term`; removed `once_cell` in favor of `std::sync`; upgraded all direct dependencies (drops `time 0.1`, `proc-macro-error`, `instant` and their advisories). Rendered output is unchanged.
- Added `cargo-deny` (`deny.toml`, `deny` CI job) and weekly Dependabot updates for Cargo and GitHub Actions.
- CI now builds, lints and tests on Windows.

### Build
- Releases are built and published by a [cargo-dist](https://github.com/axodotdev/cargo-dist) generated workflow (`.github/workflows/release.yml`) with shell/PowerShell installers, SHA-256 checksums, and build attestations. Replaces `publish.yml` and `test.yml`.
- `repository`/`homepage` in `Cargo.toml` point at the `jeiang/erdtree` fork.

## [3.1.2] - 2023-07-02

### Bug Fixes
- [Fix loading .erdtree.toml on Windows](https://github.com/solidiquis/erdtree/issues/217) [#218](https://github.com/solidiquis/erdtree/pull/218)
- [Fix race to print to stdout/stderr which made error messages not appear at times](https://github.com/solidiquis/erdtree/issues/219) [#220](https://github.com/solidiquis/erdtree/pull/220)

## [3.1.1] - 2023-07-01

[This patches](https://github.com/solidiquis/erdtree/pull/215) a deadlock that occurs when `--pattern` fails to make any matches and the progress indicator is enabled which causes `erdtree` to completely freeze.

## [3.1.0] - 2023-07-01

### [What's new](https://github.com/solidiquis/erdtree/pull/202)
- [Multiple configs with .erdtree.toml](https://github.com/solidiquis/erdtree/pull/201)
- [Increased performance with --suppress-size](https://github.com/solidiquis/erdtree/pull/203)
- [-x, --one-file-system](https://github.com/solidiquis/erdtree/pull/204)
- [Support for NO_COLOR](https://github.com/solidiquis/erdtree/pull/205)
- [Inverted flat layout](https://github.com/solidiquis/erdtree/pull/206)
- [Aliases: atime, ctime, and mtime](https://github.com/solidiquis/erdtree/pull/207)
- [ctrlc handler to restore cursor if progress indicator is enabled](https://github.com/solidiquis/erdtree/pull/210)


### [.erdtree.toml](https://github.com/solidiquis/erdtree/pull/201)

First and foremost:

**`.erdtreerc` is planned for deprecation by v3.3 so please migrate to `.erdtree.toml` by then.**

There is now support for multiple configs:

```
-c, --config <CONFIG>  Use configuration of named table rather than the top-level table in .erdtree.toml
```

So given the following example `.erdtree.toml`:

```toml
icons = true
human = true

# Compute file sizes like `du`
[du]
disk_usage = "block"
icons = true
layout = "flat"
no-ignore = true
no-git = true
hidden = true
level = 1

# Do as `ls -l`
[ls]
icons = true
human = true
level = 1
suppress-size = true
long = true
no-ignore = true
hidden = true

# How many lines of Rust are in this code base?
[rs]
disk-usage = "line"
level = 1
pattern = "\\.rs$"
```

```
$ erd

# equivalant to 

$ erd --human --icons
```

...

```
$ erd -c ls

# equivalent to

$ erd --icons --human --level 1 --suppress-size --long --no-ignore --hidden
```

etc.

For further information on how to get started with the new `.erdtree.toml` please refer to the [README.md](README.md#toml-file).

**NOTE**:
- Multiple configs are only supported via `.erdtree.toml`.
- If you have both a `.erdtree.toml` and `.erdtreerc` then the latter will take precedent. Attempts to use `--config` in said case will result in an error and a warning asking to migrate from `.erdtreerc` to `.erdtree.toml`.
- Again: **`.erdtreerc` will be deprecated in favor of `.erdtree.toml` by v3.3**


## [3.0.2] - 2023-06-12
- Added support for `.erdtree.toml`

### Bug fixes
- [Fixed segmentation fault that occurs with `--long` when file has an invalid user or group](https://github.com/solidiquis/erdtree/pull/193)
- [Updated deprecated Nerd symbols](https://github.com/solidiquis/erdtree/pull/192)
- [Change CJK and emoji block icons](https://github.com/solidiquis/erdtree/pull/194)

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/v3.0.1...v3.0.2

## [3.0.1] - 2023-05-28

### Bug fixes
- Fixed issue where empty directories were automatically being pruned despite not opting into `--prune`.
    - https://github.com/solidiquis/erdtree/issues/185
- Fixed issue where searching via globs or regex doesn't work when user has a config file.

### Other changes:
- Added exit codes to `erdtree`.
- Progress indicator now acquires a lock to `stdout` reduce likelihood of printing the progress-text being a bottleneck.
- Some code-cleanup.

### Pull Requests
- https://github.com/solidiquis/erdtree/pull/183
- https://github.com/solidiquis/erdtree/pull/186
- https://github.com/solidiquis/erdtree/pull/187

### Contributors
- [KP64](https://github.com/KP64)

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/v3.0.0...v3.0.1

## [3.0.0] - 2023-05-25

### Bug fixes
- [Completions now properly reference the new binary name](https://github.com/solidiquis/erdtree/commit/c4ff0dacb137f1007af27f692f1e5ee66bf47cb6), `erd`
    - https://github.com/solidiquis/erdtree/issues/141
    - https://github.com/solidiquis/erdtree/issues/143
    - https://github.com/solidiquis/erdtree/issues/150
- [Symlink target now shows full path rather than just file name](https://github.com/solidiquis/erdtree/pull/162)
    - https://github.com/solidiquis/erdtree/issues/148
- `--dir-order <DIR_ORDER>` [added to address ordering ambiguity with arg names](https://github.com/solidiquis/erdtree/pull/161)
    - https://github.com/solidiquis/erdtree/issues/149
- [Fixed NetBSD build error associated with xattrs](https://github.com/solidiquis/erdtree/commit/33d918f2acc68f2782d1fada8384aeadec57f3fe)
    -  https://github.com/solidiquis/erdtree/issues/157
- [Fixed issue where `--level` would omit files from the total count](https://github.com/solidiquis/erdtree/pull/169)
- [Added support for %APPDATA% config folder for Windows](https://github.com/solidiquis/erdtree/pull/154)
    - https://github.com/solidiquis/erdtree/issues/152

### Additions
- `-C, --color` https://github.com/solidiquis/erdtree/pull/147
- Support for owner and group, changed default columns for `l, --long`, and added optional long-view arguments https://github.com/solidiquis/erdtree/pull/174
- Support customizing time output format https://github.com/solidiquis/erdtree/pull/165
- Support for sorting files by modified time, access time, and created time [55783ff](https://github.com/solidiquis/erdtree/pull/155/commits/55783ff7957a1e42c6d06dfd84682188b74b2cec)
- Support for reporting block usage, line-count, and word-count https://github.com/solidiquis/erdtree/pull/172 
- Added progress indicator https://github.com/solidiquis/erdtree/pull/176

### New Contributors
- [iquiw](https://github.com/iquiw)
- [KP64](https://github.com/KP64)
- [m4rch3n1ng](https://github.com/m4rch3n1ng)
- [demilich1](https://github.com/demilich1)

For a more comprehensive overview of `erdtree` v3.0.0, please refer to the [README.md](README.md).

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/v2.0.0...v3.0.0

## [2.0.0] - 2023-04-26

### What's Changed

`erdtree` v2.0.0 introduces numerous breaking changes as well as a plethora of new features. Most breaking changes are predicated on the fact that
arguments were either renamed, removed, or fundamentally modified. The following is a list of all the PRs that document these changes and feature additions:

- https://github.com/solidiquis/erdtree/pull/130
- https://github.com/solidiquis/erdtree/pull/132
- https://github.com/solidiquis/erdtree/pull/135
- https://github.com/solidiquis/erdtree/pull/136
- https://github.com/solidiquis/erdtree/pull/137
- https://github.com/solidiquis/erdtree/pull/138
- https://github.com/solidiquis/erdtree/pull/139
- https://github.com/solidiquis/erdtree/pull/131

Perhaps the most important change to note is that the compiled binary has been renamed from `et` to `erd` in order to address the following issue
regarding name collisions with other programs: https://github.com/solidiquis/erdtree/issues/23

For a more comprehensive overview of `erdtree` v2.0.0, please refer to the [README.md](README.md).

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/v1.8.1...v2.0.0

## [1.8.1] - 2023-04-11

### What's Changed
* Fix some typos by @goggle in https://github.com/solidiquis/erdtree/pull/110
* add clap requires to flags that depent on --report by @jhscheer in https://github.com/solidiquis/erdtree/pull/111
* refactor tests: move --no-config to mod::run_cmd by @jhscheer in https://github.com/solidiquis/erdtree/pull/112
* Prevent panic when `--prune` is used with `--glob` which results in empty match set by @solidiquis in https://github.com/solidiquis/erdtree/pull/116
* Add ability to take glob patterns from stdin by @jhscheer in https://github.com/solidiquis/erdtree/pull/114
* Refactor/node and support hard link detection on Windows by @solidiquis in https://github.com/solidiquis/erdtree/pull/118
* Support colorless output when redirecting/piping stdout; also provide `--no-color` option by @solidiquis in https://github.com/solidiquis/erdtree/pull/120
* remove ansi escapes for default icon by @solidiquis in https://github.com/solidiquis/erdtree/pull/122

### New Contributors
* @goggle made their first contribution in https://github.com/solidiquis/erdtree/pull/110
* @jhscheer made their first contribution in https://github.com/solidiquis/erdtree/pull/111

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/v1.7.1...v1.8.1

## [1.7.1] - 2023-03-30

### What's Changed
* fix issue where not-existent directory as cli arg causes infinite loop by @solidiquis in https://github.com/solidiquis/erdtree/pull/107

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/1.7.0...v1.7.1

## [1.7.0] - 2023-03-30

### What's Changed
* Fix windows can not recognize the tag version when publishing by @Tlntin in https://github.com/solidiquis/erdtree/pull/91
* Fix the problem that test actions cannot upload windows binary files, add the function of custom form to set tag version. by @Tlntin in https://github.com/solidiquis/erdtree/pull/94
* Reduce default thread count by @solidiquis in https://github.com/solidiquis/erdtree/pull/99
* option for plain text disk usage reporting by @solidiquis in https://github.com/solidiquis/erdtree/pull/102
* Prune bug by @solidiquis in https://github.com/solidiquis/erdtree/pull/103
* dirs-only by @solidiquis in https://github.com/solidiquis/erdtree/pull/104
* Feature/file count by @solidiquis in https://github.com/solidiquis/erdtree/pull/105

### New Contributors
* @CosmicHorrorDev made their first contribution in https://github.com/solidiquis/erdtree/pull/93
* @KP64 made their first contribution in https://github.com/solidiquis/erdtree/pull/100
* @Masynchin made their first contribution in https://github.com/solidiquis/erdtree/pull/98

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/v1.6.0...1.7.0


## [1.6.0] - 2023-03-20

### What's Changed
* Add NetBSD instructions by @0323pin in https://github.com/solidiquis/erdtree/pull/77
* Add repology badge by @jubalh in https://github.com/solidiquis/erdtree/pull/76
* fix issue where level wasn't being read from config by @solidiquis in https://github.com/solidiquis/erdtree/pull/78
* add scoop manifest by @fawni in https://github.com/solidiquis/erdtree/pull/80
* default to num logical cpus rather than 4 threads by @solidiquis in https://github.com/solidiquis/erdtree/pull/81
* Add support for generating shell completions by @Brezak in https://github.com/solidiquis/erdtree/pull/82
* Fix miscoloration of directories that have extension by @fawni in https://github.com/solidiquis/erdtree/pull/83
* [Optimization] - Upgraded heap-based tree data structure to an index-tree by @solidiquis in https://github.com/solidiquis/erdtree/pull/86
* Replace tempdir crate with tempfile crate by @Brezak in https://github.com/solidiquis/erdtree/pull/87
* fix issue where ansi escapes were being printed raw on windows by @solidiquis in https://github.com/solidiquis/erdtree/pull/90

### New Contributors
* @0323pin made their first contribution in https://github.com/solidiquis/erdtree/pull/77
* @jubalh made their first contribution in https://github.com/solidiquis/erdtree/pull/76
* @Brezak made their first contribution in https://github.com/solidiquis/erdtree/pull/82

**Full Changelog**: https://github.com/solidiquis/erdtree/compare/v1.5.2...1.6.0

## [1.5.2] - 2023-03-15

### Bug Fixes
- Stray print

## [1.5.1] - 2023-03-15

### Bug Fixes
- Fixed issue where globbing didn't work when user uses a config file https://github.com/solidiquis/erdtree/pull/75

## [1.5.0] - 2023-03-14

### Additions
- Added `--size-left` to print disk usage to the left of the tree https://github.com/solidiquis/erdtree/pull/61
- Added more paths the `erdtree` config could be placed at https://github.com/solidiquis/erdtree/pull/70

### Bug Fixes
- Fixed issue where `--dirs-first` wouldn't work unless `-s, --sort` was specified https://github.com/solidiquis/erdtree/pull/67
- Fixed isse where arguments from the `erdtree` config were being completely disregarded https://github.com/solidiquis/erdtree/pull/74

### Contributors

- [bryceberger](https://github.com/bryceberger)
- [fawni](https://github.com/fawni)

## [1.4.1] - 2023-03-12

### Bug Fixes
- [config file boolean options not working](https://github.com/solidiquis/erdtree/pull/60)

## [1.4.0] - 2023-03-12

### Bug Fixes
- [--ignore-git didn't ignore .git](https://github.com/solidiquis/erdtree/pull/59)

### Additions
- [sanders41](https://github.com/sanders41): [Added --suppress-size to suppress printing disk usage](https://github.com/solidiquis/erdtree/pull/47)
- [Added ability to use a config file to override erdtree defaults](https://github.com/solidiquis/erdtree/pull/52)
- [Added -P, --prune option to prevent printing of empty branches](https://github.com/solidiquis/erdtree/pull/55)
- [Added -p, --prefix to toggle between binary and SI prefixes when reporting disk usage](https://github.com/solidiquis/erdtree/pull/54)

### Contributors
- [sanders41](https://github.com/sanders41)

## [1.3.0] - 2023-03-04

### Bug Fixes
- [Fixed panic when file names contain non Unicode sequences](https://github.com/solidiquis/erdtree/pull/32)
- [Fixed panic when running from root directory](https://github.com/solidiquis/erdtree/pull/33)

### Additions
- [bryceberger](https://github.com/bryceberger): [Allow multiple uses of the same option for override](https://github.com/solidiquis/erdtree/pull/35)
- [bryceberger](https://github.com/bryceberger): [--dirst-first sorting option](https://github.com/solidiquis/erdtree/pull/38)
- [Added option to toggle logical vs. physical size and changed size sorting default so that largest is on bottom](https://github.com/solidiquis/erdtree/pull/39)
- [If multiple hardlinks in the same file-tree only one is taken into account](https://github.com/solidiquis/erdtree/pull/40)
- [Can now adjust scale of disk usage report](https://github.com/solidiquis/erdtree/pull/41)

### Major Changes
- [Binary prefixes have now replaced SI prefixes for reporting disk usage](https://github.com/solidiquis/erdtree/commit/b118006640a53e8083977d393beb1eca1c239e15)

### Special thanks

Thank you to all of the folks from [this Reddit thread](https://www.reddit.com/r/rust/comments/11ioq1n/erdtree_v120_a_modern_multithreaded_alternative/) who helped shape `erdtree` with their very valuable feedback as well as contributors!


## [1.2.0] - 2023-03-04

### What changed
- [Icon support](https://github.com/solidiquis/erdtree/pull/24)
- [--ignore-git](https://github.com/solidiquis/erdtree/pull/25)
- [Better UI for symlinks](https://github.com/solidiquis/erdtree/pull/26)

## [1.1.0] - 2023-02-14

### What changed
- `-S, --follow-links` added to give option to traverse symlinks to directories. If enabled the disk usage of the target directory is considered; additionally, descendents of symlink target directory have different color branches.
- CLI options in help text alphabetized with the exception of `-h, --help` and `-V, --version`.
- Minor refactors for clarity and organization.
- More comprehensive test coverage.

### Contributors
- [jprochazk](https://github.com/jprochazk): [Filtering functionality via glob options](https://github.com/solidiquis/erdtree/pull/12)
- [tintin](https://github.com/Tlntin): [Cross-compilation and CI](https://github.com/solidiquis/erdtree/pull/18)

## [1.0.0] - 2023-02-07

Did a complete rewrite with emphasis on an intuitive interface and performance. Notable changes:
- Binary renamed to `et` for brevity.
- Respects `.gitignore` and hidden file rules.
- Parallel filesystem traversal.
- Completely new CLI. `$ erdtree -h` for usage info.
- Uses `LS_COLORS` environment variable for file coloring.

## [0.1.0] - 2022-05-08

First release.
