# erd in Blood

A port of `erd` to [Blood](https://github.com/anomalyco/blood) 0.0.20, to compare speed, size, memory and
testability with the Rust version. It runs on macOS (Apple silicon) and Linux.

```sh
cd blood
blood pkg fetch
blood build --opt s --lto full -o ./erd   # smallest build that is not slower; needs clang and lld on Linux
blood lint
blood test                                # 8 seeds per property
blood test --engine vm --seeds 0:500 -k interleaving
```

The Rust integration tests and the benchmark take another binary:

```sh
ERD_BIN=$PWD/blood/erd cargo test --test '*'
python3 bench/run.py --variant blood --bin blood/erd --out /tmp/blood-bench
```

`long-real-all` and `icons-color-real` differ from the frozen reference of the benchmark for the current Rust
build too.

## Results

Medians of interleaved runs with warm caches, Rust → Blood. CPU is user and system time together. macOS is
an M3 Pro with 5 threads, Linux a Ryzen 7 7800X3D with 8.

| Corpus | macOS wall ms | CPU ms | RSS MB | Linux wall ms | CPU ms | RSS MB |
|---|---|---|---|---|---|---|
| tiny | 2.6 → 2.4 | 2 → 2 | 3.4 → 2.6 | 1.1 → 0.6 | 1 → 0 | 4.7 → 3.1 |
| repo | 5.8 → 5.1 | 8 → 7 | 4.9 → 4.3 | 2.4 → 2.2 | 5 → 5 | 5.7 → 5.0 |
| tree, 45,000 entries | 31.4 → 30.1 | 137 → 132 | 9.7 → 8.1 | 12.2 → 11.4 | 63 → 58 | 10.3 → 9.1 |
| real, 38,000 | 42.8 → 39.8 | 190 → 177 | 11.7 → 8.9 | 15.0 → 13.1 | 74 → 68 | 10.9 → 9.2 |
| smalldirs, 63,000 | 126.2 → 104.1 | 543 → 494 | 13.6 → 11.4 | 31.4 → 28.4 | 174 → 160 | 12.9 → 9.3 |
| wide, 100,000 | 91.0 → 57.1 | 275 → 252 | 20.3 → 15.2 | 35.9 → 25.1 | 132 → 122 | 16.4 → 13.9 |
| tree `-l` | 44.1 → 30.4 | 192 → 124 | 17.4 → 13.8 | 24.6 → 23.1 | 138 → 131 | 16.3 → 14.3 |
| text `-d word` | 12.0 → 11.2 | 45 → 40 | 4.1 → 4.3 | 4.6 → 3.8 | 22 → 17 | 5.3 → 4.8 |

| Binary | macOS | Linux |
|---|---|---|
| Blood, `--opt s --lto full` | 1.59 MB | 1.68 MB |
| Rust, release profile | 4.53 MB | 5.48 MB, 4.20 MB stripped |
| Rust, fat LTO, one codegen unit, `panic=abort`, stripped | 2.42 MB | |

## Differences

- `--completions` is refused, and there is no progress indicator.
- Usage errors name the options at fault, but not every option that was given, and suggest no similar
  values. Errors in a regular expression are worded by Blood's `regex` package.
- On Linux the walk keeps its number of threads when it waits for a slow disk; the Rust one adds more.
- There is no Windows support.

## Layout

| File | Purpose |
|---|---|
| `main.blood` | Entry point: options, plan of the walk, output |
| `args.blood`, `config.blood`, `opts.blood` | Command line, configuration file, options |
| `sys.blood`, `bulk.blood` | System calls. `Disk` is the file system as the walk sees it |
| `walk.blood`, `rules.blood`, `glob.blood`, `filter.blood`, `count.blood` | Parallel walk, ignore rules, line and word counts |
| `cols.blood`, `tree.blood`, `sorting.blood` | Entries as columns, sizes, order |
| `render.blood`, `long.blood`, `style.blood`, `text.blood` | Rows |
| `icons.blood`, `help.blood` | Generated from the Rust version |
| `disk_tests.blood` | A disk in memory that stands in for `Disk` in tests |
