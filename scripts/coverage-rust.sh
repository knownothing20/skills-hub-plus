#!/usr/bin/env bash
set -euo pipefail

if [[ "${GITHUB_ACTIONS:-}" != true ]]; then
  echo "Rust coverage runs only in GitHub Actions." >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR/src-tauri"

cargo llvm-cov --workspace --html --output-dir "$ROOT_DIR/coverage/llvm-cov"
