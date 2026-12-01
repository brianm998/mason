# 1417: a parse-only check after each edit, reporting only new errors

Status: built (s1427); waits for the owner's approval (see Trust).

## Decision

- A definition setting `[edit_check.<language>]` with `globs` and `command`. It is in the definition, so it comes from the base commit: a task cannot change the command its own edits run.
- Two Claude Code hooks, only for sessions whose definition has the setting: a PreToolUse `mason hook edit-snapshot` keeps the file as it was, and a PostToolUse `mason hook edit-check` runs the command on both versions and returns the added errors as `additionalContext`.
- It only reports. The edit is never reverted or refused (SWE-agent reverts; reverting would make the agent re-send the whole edit, and a multi-step change may be unparseable between steps).
- It fails open. No policy, no snapshot, a missing tool, a run over its 2 s time box, or output with no error lines: nothing is said. Type errors stay with `run_check`.
- Errors are compared as a multiset of messages without file, line or column, so shifted lines are not new errors. Among equal messages, one whose source line is unchanged counts as the old one.
- Both versions are checked as copies in the session's own directory, so what the command says about the surroundings (rustfmt resolving `mod` lines) is alike for both and never touches the worktree. Only errors located in the checked file count.
- The language names the error format to read: `rust` (rustfmt) and `swift` (`swiftc -parse`). `kotlin` is refused: no parse-only Kotlin command was available to verify.

## Trust

- `crates/definition/src/validate.rs` is protected: it gains the rules for the new setting (known language, at least one non-empty glob, a program, a `{file}` argument). It loosens no existing rule. Needed because a mistyped check would otherwise be silently off.
- `scripts/exit/s1427.sh` is a new exit test under the protected `scripts/exit/**`.
- The setting makes agents' sessions run a command the definition names, on every matching edit. `.mason/` is already protected, so turning it on or changing it is the owner's call. This change does not turn it on.

## Not done

- `.mason/mason.toml` is unchanged. A block for this repository, for the owner to add:

```toml
[edit_check.rust]
globs = ["**/*.rs"]
command = ["rustfmt", "--edition", "2021", "--check", "--color", "never", "{file}"]

[edit_check.swift]
globs = ["clients/swift/**/*.swift"]
command = ["swiftc", "-parse", "{file}"]
```

  A daemon older than this change refuses a definition with `edit_check` as an unknown key, so add it after the update.
