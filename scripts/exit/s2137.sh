#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2137 exit test: what the pipeline learns is acted on. The lesson metric and the pure rule,
# estimate and agreement arithmetic (core unit tests), the migration lock, the shadow-routing
# peers (proxy unit test), and a real daemon: a didnt_help finding files one revert proposal,
# idle and overridden rules are proposed for removal, a corrected landed task is offered as an
# eval case, the shadow routing logs and changes no choice, the digest carries the critic error.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-core --lib introspect::
cargo test -q -p mason-store
cargo test -q -p mason-daemon --lib proxy::
cargo test -q -p mason-daemon --test it -- learning::
echo "s2137 OK"
