#!/bin/sh
# Compares the format, and builds with warnings as errors.
set -eu
cd "$(dirname "$0")/.."
cargo fmt --check
exec cargo clippy --locked --quiet --all-targets -- -D warnings
