#!/bin/sh
# Plants mistakes into what was changed since main, one at a time, and tells which of them no
# test notices: https://mutants.rs
#
# Usage: mutants.sh [COMMIT TO COMPARE WITH] [OPTIONS FOR cargo mutants]
set -eu
cd "$(dirname "$0")/.."
since=origin/main
case ${1:-} in
"" | -*) ;;
*)
    since=$1
    shift
    ;;
esac
mkdir -p target
git diff --merge-base "$since" -- src >target/mutants.diff
if [ ! -s target/mutants.diff ]; then
    echo "nothing in src/ was changed since $since"
    exit
fi
# Every copy of the sources is built, which can be too much for a /tmp in memory. The path has to
# be short, as it is a part of those of sockets.
TMPDIR=${MUTANTS_TMPDIR:-${XDG_CACHE_HOME:-$HOME/.cache}}
export TMPDIR
mkdir -p "$TMPDIR"
# A mistake with which a test never ends was noticed as well: that alone is no failure.
status=0
cargo mutants --no-shuffle --in-diff target/mutants.diff --output target \
    --config tests/mutants.toml --cargo-arg=--locked "$@" || status=$?
case $status in
2 | 3) [ -s target/mutants.out/missed.txt ] || exit 0 ;;
esac
exit "$status"
