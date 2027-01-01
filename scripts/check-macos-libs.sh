#!/usr/bin/env bash
set -euo pipefail
if [ "$(uname -s)" != Darwin ]; then
  exit 0
fi
cargo build --release --locked
bad=$(otool -L target/release/erd | tail -n +2 | awk '{print $1}' | grep -v '^/usr/lib/libSystem\.B\.dylib$' || true)
if [ -n "$bad" ]; then
  echo "target/release/erd links libraries other than libSystem:" >&2
  echo "$bad" >&2
  exit 1
fi
