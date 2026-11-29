#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
set -e
cargo test -p mason-core fail_class
