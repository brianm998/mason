#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2835 exit test: the GitHub-links feature is declared and the Swift sources exist.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: \|^# s2835' docs/stages/s2835.md
grep -q '^\[feature.github-links\]' clients/features.toml
test -f clients/swift/Sources/MonitorCore/GithubLinks.swift
test -f clients/swift/Sources/MonitorUI/GithubLinks.swift
echo "OK s2835"
