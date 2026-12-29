#!/bin/sh
# Compiles the program with each part that a build can leave out alone, then
# tests it without any of them.
set -eu
cd "$(dirname "$0")/.."
export RUSTFLAGS="${RUSTFLAGS:--Dwarnings}"
parts=$(sed -n '/^\[features\]/,/^\[dep/s/^\([a-z-]*\) = .*"dep:.*/\1/p' Cargo.toml)
[ -n "$parts" ]
for part in $parts; do
    echo "$part"
    cargo check --locked --quiet --all-targets --no-default-features --features "$part"
done
exec cargo test --locked --quiet --no-default-features
