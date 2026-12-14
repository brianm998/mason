<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2411: Compiler errors go into the feedback of a nameless red

Status: accepted.

SwiftPM ends a failed build with `error: fatalError` after the real errors, so the 40-line tail hid
them and develop rounds guessed. `basered::compiler_errors` collects the lines `first_error`'s rule
accepts, deduplicated by `normalise`; `suites.rs` adds them before the tail for a nameless red only.
This only adds text; it changes no verdict. Touches protected `suites.rs` and `crates/testing`.
