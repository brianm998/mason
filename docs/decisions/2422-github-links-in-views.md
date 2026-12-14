<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2422: Views carry GitHub links, built in one module, checked by a rule

Status: accepted.

The daemon builds every GitHub link in `github_links.rs` from the remote-run registry's record
and the project's GitHub web base, so landing, the task rows and the agent list choose a page the
same way: running job, run, Actions list of the branch, runners page while a unit is awaited. A
project with no GitHub base sends no link. The rule "the active part is on GitHub, so there is a
link" is a pure function over the built `BatchLine`, called in tests, and a WARN once per batch or
task at run time. It only reports: no verdict or placement depends on a link.
