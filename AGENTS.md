# Repository Guidelines

## Project Overview

`erdtree` (binary `erd`) is a cross-platform, multithreaded filesystem and disk-usage tool. It combines parts of `du`, `tree`, `find`, `wc`, and `ls`: it respects `.gitignore` and hidden-file rules, reports physical/logical/block/word/line sizes, supports regex/glob filtering, several layouts, sorting, icons, `LS_COLORS`, and a Unix long view.

## Architecture & Data Flow

Single Cargo package, single binary. `src/main.rs` is the only orchestration point:

```mermaid
flowchart LR
  A[Context::try_init<br/>CLI + config merge] --> B[styles::init<br/>+ optional progress Indicator]
  B --> C[Tree::try_init<br/>walk::Walker, one sink per worker]
  C -->|columns per worker| D[Columns::merge<br/>struct of arrays]
  D --> E[tree::topo<br/>dedupe, sizes, sort, prune, filters]
  E --> F[render::write<br/>Rows per layout, parallel row chunks, ordered writer]
```

Each stage's design and invariants are in `docs/architecture.md`, one section per stage. Read a stage's section before changing its code, and update it in the commit that changes what it states.

Pitfalls:
- Walk order and record order are not tree order. Only assembly sorts.
- A tree deeper than `PATH_MAX` is walked on Linux and macOS (everything is relative to directory fds); `tests/deep_path.rs` covers it. `tests/walk_threads.rs` and `walk::test` compare many threads with one on directories above the split threshold; the integration helper `run_cmd` uses `--threads 1`, so splitting is not covered by the other integration tests.
- `--level` limits display only; traversal and size totals still cover the full tree. `--traversal-depth` (same depth numbering, root = 0) limits the walk itself (`Walker::max_depth`), so sizes and counts then cover only traversed entries.
- `--dirs-only`, prune and `--min-size` clear `alive` flags after sizes are computed; column widths are computed over all nodes except after `--min-size`.
- An inode reached more than once counts once, towards the entry not reached through a symlink, then with the least path.

## Key Directories

| Path | Purpose |
|---|---|
| `src/context/` | CLI args, config discovery/merge, platform options, `error.rs` |
| `src/walk/` | Parallel walker, directory listings per platform (`listing/`) and ignore rules (`rules.rs`) |
| `src/tree/` | Columns, assembly, `topo.rs` algorithms and Kani proofs, `node/`, `error.rs` |
| `src/disk_usage/` | Size metrics (`file_size/`) and units |
| `src/render/` | Row order per layout, row writer, prefix cursor, long view, escape-preserving truncation |
| `src/styles/`, `src/icons/` | Colors, themes, icons |
| `src/fs/` | `Stat`/`Kind` (`stat.rs`), dirfd syscalls (`at/`: shared, `linux.rs`, `macos.rs`), inode and device numbers, Unix permissions, xattrs, `PATH_MAX` |
| `tests/` | Integration tests (one target per file), `tests/data/` fixtures |
| `example/` | `.erdtree.toml` (with `du`/`ls`/`rs` profiles) |
| `assets/` | README screenshots only |
| `bench/` | Performance ratchet harness: `corpus.py` builds the frozen corpora (in `~/.cache/erd-bench`, outside any git checkout), `cases.json` lists the cases, `run.py` checks output byte-identical to a reference binary and times both interleaved |

## Development Commands

Commands need the Nix dev shell (`flake.nix`, toolchain from `rust-toolchain.toml` via rust-overlay): pi's `run` is already inside it; elsewhere `nix develop -c <cmd>`.

```sh
cargo build                     # debug build
cargo run -- --threads 1 tests/data   # run erd on fixtures
cargo fmt --all -- --check      # CI gate; rustfmt.toml: match_block_trailing_comma = true
cargo clippy --all-targets --locked -- -D warnings   # CI gate
cargo test --locked             # CI gate (Linux, macOS, Windows)
cargo build --release --locked  # plain release build
dist plan                       # preview release artifacts (needs cargo-dist: nix shell nixpkgs#cargo-dist)
nix fmt flake.nix               # format flake.nix
nix flake check                 # crane checks: package build, clippy -D warnings, fmt, tests
nix build                       # crane release build (result/bin/erd); `nix run . -- <args>`
```

## Code Conventions & Common Patterns

- Rust edition 2024, MSRV 1.88 (`Cargo.toml`). Do not use std APIs newer than 1.88. Colors use `nu-ansi-term` (also enabled in `lscolors`); lazy statics use `std::sync::{OnceLock, LazyLock}`.
- Lints: `src/main.rs` enables `clippy::all`, `pedantic`, `nursery`, `cargo`, and more; CI denies all warnings. Fix lints instead of adding allows; a narrow `#[allow]` needs a comment with the reason (see `src/walk/mod.rs`).
- Errors: per-subsystem `thiserror` enums (`src/context/error.rs`, `src/context/config/error.rs`, `src/tree/error.rs`) with `From` conversions and `?`. Only `main` prints errors (stderr, once) and sets the exit code.
- Platform code: gate with `#[cfg(unix)]` / `#[cfg(windows)]` at module, field, and match-arm level (see `src/fs/`, `src/tree/columns.rs`). The fd-relative walk of Linux and macOS is `#[cfg(fd_walk)]`, a cfg `src/build.rs` sets for those two targets; write `fd_walk`, not `any(target_os = "linux", target_os = "macos")`. Windows builds on stable (hard-link identity via `windows-sys` in `src/fs/inode.rs`); CI builds and tests Windows, so keep both platforms compiling.
- Options are `Copy` + clap `ValueEnum` enums where practical. Global immutable state uses `OnceLock`/`LazyLock`; the only shared mutable statics are the `fs::probe::Probed` latches (whether a newer system call is available).
- New CLI flag: add it to `Context` (or a sub-struct) with a doc comment (clap uses it as help text), make sure TOML kebab/snake keys map to it, then update the literal `erd --help` output in `README.md` (Usage section).
- `CONTRIBUTING.md`: document what the code cannot say (constraints, invariants, external facts); no comments that restate the code; update README for user-visible changes; output changes need integration tests; open an issue before a PR.

## Important Files

- `src/main.rs`: entry point, lint policy; builds one tree per root, then writes them with separators and the combined summary line; prints errors and sets the exit status.
- `src/context/mod.rs`: all CLI options and defaults (threads default and `--threads 0`: `Context::num_threads`, `available_parallelism` capped at the performance cores on macOS, fallback 3).
- `src/context/args.rs`: CLI/config reconciliation.
- `src/context/config.rs`: TOML discovery; inside an `erdtree` config directory the names `.erdtree.toml`, `erdtree.toml` and `config.toml` are tried in that order (`{…}` below). Unix order: `$ERDTREE_TOML_PATH`, `$XDG_CONFIG_HOME/erdtree/{…}`, `$XDG_CONFIG_HOME/.erdtree.toml`, `$HOME/.config/erdtree/{…}`, `$HOME/.erdtree.toml`. Windows: `$ERDTREE_TOML_PATH`, `%APPDATA%\erdtree\{…}`.
- `src/walk/mod.rs`, `src/tree/mod.rs`: walk and tree assembly.
- `.github/workflows/ci.yml`: fmt, clippy, tests on Linux/macOS/Windows, clippy for the release targets no other job builds (aarch64 and musl Linux, x86-64 macOS, plus i686 Linux; `cross` job), MSRV `cargo check` on 1.88.0, `cargo deny check` (`deny` job, config in `deny.toml`: advisories, licenses allowlist, bans warn on duplicates/wildcards, crates.io-only sources), aggregated into the `ci-pass` job (the required check for `master`; it reads the conclusion of every job of the run through the API, since `needs.*.result` missed cancelled matrix legs).
- `.github/workflows/nix.yml`: builds the x86_64-linux flake checks (`erdtree`, `clippy`, `fmt`, `test`) with the garret binary cache (`https://cache.jeiang.dev`) as a substituter. On pushes to `master` it also pushes every path built during the job to garret through `.ci/garret.sh` (`hook` writes the post-build hook, `watch` starts the client, `drain` pushes what is left; config in `.ci/garret.toml`), authenticated by GitHub OIDC (`id-token: write`, no secrets); the client is built from garret at `GARRET_CLIENT_REV`. Pushing fails unless the garret server allow-lists this repo and workflow. Push failures do not fail the job. Not part of `ci-pass`.
- `.github/workflows/release.yml`: generated by cargo-dist; never edit by hand. Config lives in `dist-workspace.toml` (targets, installers `shell`/`powershell`, sha256, attestations, native `ubuntu-24.04-arm` runners for aarch64 Linux, no crates.io publish) plus `[profile.dist]` in `Cargo.toml`. After changing config run `dist generate` (`dist generate --check` verifies it is current). `dist plan` runs on every PR; pushing a tag builds and publishes a GitHub Release.
- Release procedure: bump `version` in `Cargo.toml`, update `CHANGELOG.md`, merge, then push tag `vX.Y.Z` (any tag matching `**[0-9]+.[0-9]+.[0-9]+*` that matches the Cargo version; prerelease versions such as `v3.2.0-rc.1` publish as prereleases). The crate is not published to crates.io (that name is upstream's).
- `rust-toolchain.toml`: pinned dev/CI toolchain (1.99.0). Bump it deliberately and fix new lints in the same PR; `nix develop` and CI both follow it.
- `flake.nix` / `flake.lock`: dev shell, `packages.erdtree` (default), and `checks` (`erdtree`, `clippy`, `fmt`, `test`) built with crane. The crane source set is `commonCargoSources` plus `tests/`; add other non-Cargo files that builds or tests read to that fileset. The `test` check skips `styles::entry::test::setuid_bits_match_ls_colors` and the `setuid_bit::` goldens in `tests/color.rs`, since the Nix sandbox refuses setuid/setgid bits; keep such cases in tests of their own so the rest runs. Update with `nix flake update`.
- `CHANGELOG.md`: SemVer release notes.

## Runtime/Tooling Preferences

- Cargo; no workspace, no Cargo features, no profile overrides. CI installs the `rust-toolchain.toml` version with `rustup toolchain install`; the `msrv` job overrides it with `RUSTUP_TOOLCHAIN: 1.88.0`. When raising `rust-version` in `Cargo.toml`, update that job.
- macOS start-up: the binary must link only `libSystem` (check `otool -L target/release/erd`); dyld loading frameworks cost about 1.5 ms per run. `src/build.rs` passes `-Wl,-dead_strip_dylibs` on macOS. Do not enable a dependency feature that links a framework.
- Windows builds on stable Rust and runs in CI (clippy and tests). `tests/data` is marked `-text` in `.gitattributes` so fixture sizes stay byte-exact on Windows.
- Dependabot (`.github/dependabot.yml`) opens weekly PRs for `cargo` and `github-actions`. Run `cargo deny check` locally with `nix shell nixpkgs#cargo-deny -c cargo deny check`; new dependency licenses must be added to `deny.toml` deliberately.
- `Cargo.lock` is committed; releases build with `--locked`. Do not hand-edit it.

## Testing & QA

- Standard `#[test]` harness. No `assert_cmd` or snapshot crate. Dev deps: `indoc`, `strip-ansi-escapes`, `tempfile`.
- Integration tests run the test build of `erd` (`CARGO_BIN_EXE_erd`) through the one harness, the `tests/utils/mod.rs::Erd` builder. Every run is isolated from the machine: `HOME`, `USERPROFILE`, `XDG_CONFIG_HOME` and `APPDATA` point into a temporary home of its own (`Erd::home`), git's global and system config are empty files, and `NO_COLOR`, `LS_COLORS` and `ERDTREE_TOML_PATH` are unset unless set with `.env(..)`. Arguments start with `--threads 1` (`.threads(n)`), plus `--disk-usage logical --sort name --no-config` unless `.config(toml)` (a config file through `ERDTREE_TOML_PATH`) or `.discover_config()` (config discovery in the isolated home) is used. `.ok()` requires success and `.fails(code)` requires exit `code` with empty stdout and returns stderr; a `Run` gives `stdout()` (ANSI stripped, `/` separators on Windows), `trimmed()`, `raw()` (escape sequences kept), `stderr()` and `code()`. Shorthands: `run_cmd(&[...])` is the trimmed stripped stdout of a successful run, `run_cmd_untrimmed` keeps surrounding whitespace. Assert the full rendered tree against an `indoc!` string.
- Unit tests sit beside the code, for example `src/context/config/test.rs`, `src/fs/permissions/test.rs` (Unix), `src/disk_usage/file_size/line_count.rs`.
- Run one test:
  ```sh
  cargo test --test sort sort_name -- --exact
  cargo test disk_usage::file_size::line_count::tests::lines_of_a_file -- --exact
  ```
- Adding a CLI test: new or existing `tests/<area>.rs` with `mod utils;`, use `tests/data/` fixtures, keep ordering explicit, use logical sizes (physical sizes differ by filesystem), gate Unix-only cases with `#[cfg(unix)]` (see `tests/symlink.rs`), use `tempfile::TempDir` for custom setups. Colored output is pinned byte for byte with `-C force` and `Run::raw` on an `Erd` run (`tests/color.rs`, `tests/follow_level.rs`).
- Fixture caveats: changing anything in `tests/data/` changes expected sizes and trees across many tests.
- Formal verification: `mod spec` in `src/tree/topo.rs` states the topology properties; sorting lives in `tree::psort`, node indices in `tree::id`, and shared scoped work in `src/par.rs`. `mod test` checks the topology properties exhaustively for every tree of up to 6 nodes and every root position (part of `cargo test`). `mod proofs` (only under `cfg(kani)`) checks trees of 1 to 3 nodes, one harness per property and size (`tree::topo::proofs::prune::n3`, `...::dedupe::n3_m2`, `...::hide_small::n3_k2`). `aggregate` takes no order: it sums files over child lists, then propagates directory totals deepest first. `prune` accepts any parent-first order of all nodes (`spec::is_parent_first_order`); `hide_small` accepts any connected alive set and a parent-first order of it (`spec::is_parent_first_order_of`), filtered after pruning and `--dirs-only`. The pre-order spec asserts that `preorder` produces such orders. `preorder` and `last_alive_child` have only 1-node Kani smoke harnesses because their output length is symbolic (8 GB at 2 nodes); exhaustive tests cover them. Kani trees use a depth-witness generator equivalent to `spec::is_tree`. Keep Kani inputs at concrete lengths and spec code free of loops over symbolic-length data (use `ancestors` bitsets), which exhaust CBMC's memory. Run `cargo kani -j 4 --output-format=terse` (about 1.5 minutes; install: `cargo install --locked kani-verifier && cargo kani setup`; not in the dev shell). Changes to topology algorithms need their specs updated.
- No coverage target. PRs merge only when `ci-pass` succeeds (fmt, clippy `-D warnings` natively and for the cross targets, tests on Linux/macOS/Windows, MSRV check, cargo-deny). CI does not run Kani; run `cargo kani -j 4 --output-format=terse` with Kani 0.67.0 (0.68.0 crashes on these harnesses) when changing `src/tree/topo.rs`.

## Commits

Sign every commit (`git commit -S`): the `jeiang/.dotfiles` flake pins this repository and moves that pin only onto signed commits. Merge a pull request with a merge commit or a squash: GitHub cannot sign the commits a rebase merge re-creates.
