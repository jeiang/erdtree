#!/usr/bin/env bash
set -euo pipefail
cargo_version=$(sed -nE 's/^rust-version = "([^"]+)".*/\1/p' Cargo.toml)
ci_version=$(sed -nE 's/^[[:space:]]*RUSTUP_TOOLCHAIN: ([^[:space:]]+).*/\1/p' .github/workflows/ci.yml | head -1)
normalize() {
  local v=$1
  case "$v" in
    *.*.*) echo "$v" ;;
    *.*) echo "$v.0" ;;
    *) echo "$v.0.0" ;;
  esac
}
if [ "$(normalize "$cargo_version")" != "$(normalize "$ci_version")" ]; then
  echo "Cargo.toml rust-version ($cargo_version) does not match CI RUSTUP_TOOLCHAIN ($ci_version)" >&2
  exit 1
fi
