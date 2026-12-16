#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The landing fix rung counts successful repairs against fix_attempts, remembers failed attempts
# against their red, and caps them with fix_failures.
# mason: cargo-only
cargo test -q -p mason-daemon --test it -- landing_fix_budget
