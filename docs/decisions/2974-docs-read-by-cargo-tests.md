# 2974: Docs that cargo tests read select cargo-workspace

Status: accepted

Decision: map `docs/landing-steps.md`, `docs/migrations/**` and `docs/examples/**` to cargo-workspace.
Evidence: decision 2917 removed the docs cargo selection; four cargo tests still read those files.

SPDX-License-Identifier: GPL-3.0-or-later
Signed-off-by: Brian Martin
