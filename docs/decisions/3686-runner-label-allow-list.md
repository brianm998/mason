<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3686: runner labels are an exact allow-list

SR-05: `scripts/exit/s00.sh` refuses only the text `self-hosted`.

Decision: a cargo test allows exact hosted labels, not the patterns `ubuntu-*`, `macos-*` and
`windows-*`, because a self-hosted runner can carry any label, such as `macos-mine`. A new hosted
label costs one line in the test. A dispatch input may choose the runner only in a workflow whose
sole trigger is `workflow_dispatch`.

The test guards against mistakes and shows up in review. It is not a boundary against an outside
pull request, which can edit it; the GitHub settings in `docs/self-hosting.md` are.
