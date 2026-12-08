# SPDX-License-Identifier: GPL-3.0-or-later
# Sourced by build-suite.sh and clippy-suite.sh (#2032): the build directory of the project's test
# command, `--target-dir $HOME/.cache/mason-target/$(basename "$PWD")`, so that `build`, clippy,
# `unit` and `tests` compile into one directory per slot and a test run after a build finds its
# test binaries built. A CARGO_TARGET_DIR already set (a coverage job's own) is kept.
# `--print-target-dir` as the only argument prints the directory and builds nothing.
target_dir() {
    printf '%s\n' "${CARGO_TARGET_DIR:-$HOME/.cache/mason-target/$(basename "$PWD")}"
}
use_target_dir() {
    CARGO_TARGET_DIR=$(target_dir)
    export CARGO_TARGET_DIR
}
if [ "${1:-}" = "--print-target-dir" ]; then
    target_dir
    exit 0
fi
use_target_dir
