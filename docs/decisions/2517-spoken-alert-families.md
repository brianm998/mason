<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2517. Use distinct sounds for spoken alert families

Use the macOS system sounds Ping for decisions, Basso for errors, Glass for landings and Tink for information. Basso keeps the existing low warning cue. Glass gives a landing its own bell. The daemon uses the core defaults when it speaks, and the desktop clients use their saved choices where present.

A folded announcement uses the most urgent family present in the batch. Decisions take precedence over problems, then landings, then information. The sentence orders kinds and projects by count. Projects come from existing task records, so the announcement schema needs no change.
