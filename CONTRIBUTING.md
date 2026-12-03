## Contributing to *erdtree*

Thank you for taking an interest in *erdtree*! If you'd like to play a part in the development of *erdtree*, the following forms of participation are acceptable:
  * New issues: feature requests, bug reports, questions, ideas, etc..
  * Pull requests: documentation improvements, bug fixes, code improvements, new features, etc..

The following are the general rules for contributing code:
  * Document what the code cannot say: constraints, invariants, and external facts (kernel, filesystem, or std behavior, upstream tools, measurements). Do not write comments or rustdoc that restate the code. Doc comments on CLI options are the `--help` text.
  * When adding or amending a new feature and if warranted, the `usage` as well as the `documentation` section of the README should be updated appropriately.
  * Integration tests are usually required when adding or amending a feature that alters the output.
  * All existing tests must pass, and CI must be green: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked`. With Nix, `nix develop` provides the toolchain and `nix flake check` runs the same checks.
  * Unit testing is encouraged but not required.

**Note**: Before you take the time to open a pull request, please open an issue first to open the floor for discussion.
