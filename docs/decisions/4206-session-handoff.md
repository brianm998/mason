<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4206: what is handed to a provider's app

Task 4273.

- The daemon answers what to open and the `mason` command opens it, so the monitors share one
  implementation.
- The context travels as a file in the chat's folder, not in the link: links are cut at about
  14,000 characters. The file is `.mason-handoff-*.md`, ignored through `info/exclude` (never
  `.gitignore`), created exclusively, refused if Git would not ignore it, and redacted of known
  secret shapes. Earlier briefs are left in place.
- A session whose agent needs MASON's tools (New Project, its plan, release setup, steps chat) is
  refused rather than handed over without them.
- A missing app or a link that cannot be opened is exit code 3, so a caller can use the terminal.
- A folder on another host is refused.
