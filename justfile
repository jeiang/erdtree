default:
  @just --list

fmt:
  cargo fmt --all -- --check

clippy:
  cargo clippy --all-targets --locked -- -D warnings

test:
  cargo test --locked

msrv-check:
  ./scripts/check-msrv.sh

readme-help:
  cargo test --test help --locked

check: fmt clippy test msrv-check readme-help

build:
  cargo build --locked

release:
  cargo build --release --locked

nix-check:
  nix flake check

nix-build:
  nix build

check-macos-libs:
  ./scripts/check-macos-libs.sh
