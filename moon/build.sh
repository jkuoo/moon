#!/bin/bash
# Builds Moon's engine and window, then puts the app together (run from Git Bash).
#   moon/build.sh <zeron source folder> <output folder> [cores]
# Prepare the source first with moon/prepare.js, and build our own programs with
# "cargo build --release" in this workspace.
set -eo pipefail
src=$1; out=$2; cores=${3:-8}
here=$(cd "$(dirname "$0")" && pwd)
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$src/Cargo.toml")
export PATH="$PATH:$(cygpath -u "$USERPROFILE")/.cargo/bin" CARGO_TERM_COLOR=never LUAU_CXXFLAGS=-DNDEBUG
export ZERON_ENGINE_VERSION=$version ZERON_BETA_VERSION=$version
# At the same time: each ends in one long step that uses a single core.
(cd "$src" && cargo build --release --locked -p zeron -j "$cores") & engine=$!
(cd "$src/apps/zgx" && cargo build --release --locked --features beta --target-dir target -j "$cores") & window=$!
failed=0; wait $engine || failed=1; wait $window || failed=1
[ $failed = 0 ] || { echo "the build failed"; exit 1; }
node=$(command -v node || echo /c/nodejs/node.exe)
"$node" "$(cygpath -m "$here")/stage.js" "$(cygpath -m "$src")" "$(cygpath -m "$out")" "$version"
