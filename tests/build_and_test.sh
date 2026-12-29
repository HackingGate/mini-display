#!/bin/sh
# Builds with warnings as errors, then runs the tests.
set -eu
cd "$(dirname "$0")/.."
tests/lint.sh
exec cargo test --locked --quiet
