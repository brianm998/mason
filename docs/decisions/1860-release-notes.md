# 1860: release notes for every draft, from what landed since the last public release

Decision: each ready build gets notes written by one light-tier agent session from the tasks and commits that landed since the last **public** release, kept in the record with the ids each line traces to, and put into the draft's body. If the agent cannot answer, the notes are the plain list of task titles. A build turning public writes the notes of newer drafts again from the new baseline, unless the owner edited them.

Choices:
- **Range from the last public tag, not the previous build.** The owner may publish any pending draft, so a draft's notes must not rely on an earlier draft having shipped. The baseline is worked out from the records as they are at generation time (`facts_of`, the same facts the snapshot uses), not read from the accounting snapshot, which can lag a publish. The end of the range is the build's own `base_sha`, so a draft is not credited with later landings.
- **Every line cites a known id.** The agent answers `section | text | ids`; `mason_releases::notes::parse` drops a line that cites no id the prompt gave it, and removes unknown ids from the lines it keeps. Ids are tasks (`#1234`) and, for commits with no task, the short sha. They are in the record (`notes_lines`) and printed only by `mason release notes show --ids`.
- **Two styles, one parser.** `user-facing` is plain bullets with no ids, no sections and no `internal` lines; `changelog` groups new, fixed, changed and internal. The style comes from the train's `[train.notes] style`.
- **"New since build N" is monitor-only.** `since_build` holds the lines whose ids landed after the previous build; it is in the record and the record JSON, never in the body.
- **No contract tool.** The session is a read-only `Chat` session in an empty directory whose written text is the answer, like the owner's grader sessions. A `submit_release_notes` tool would need a new `StepKind` in `contract.rs` (a protected file) and a task context the session does not have. The parser is the check instead. Not done: a terminal tool.
- **The build never waits.** Notes are made on the build thread after `ReleaseOutcomeRecorded` and after the train's lock is released. A failure is logged and the build stays as it is.
- **Fallback.** No scripted/agent answer, a session that fails to start or ends without text, or an answer with no kept line gives `source = fallback`: one line per task title and commit subject, body `- title` per line.
- **Edits are the owner's.** `ReleaseNotesEdited` sets `notes_edited`. A publish flags (`ReleaseNotesStale`, `stale_for`) an edited newer draft and leaves its body. `notes-regenerate` refuses an edited draft unless `force`; a regenerate that finds the owner edited while it ran keeps the edit.
- **One code path.** `releases/notes.rs::generate` is called by the build, by the publish trigger and by the owner's command. Only drafts are written: a published release's body is never changed (`set_notes` refuses it).
- **No protocol field.** `notes-edit` and `notes-regenerate` are new `action` strings of the existing `ReleaseCommand`; the text travels in `answer` and the force flag as `plan_action = "force"`.
- **Store.** One append-only migration adds `notes_lines`, `since_build`, `notes_source`, `notes_baseline` and `stale_for` to `releases`.

Trust: `crates/daemon/src/prompts.rs` (a built-in prompt, `release_notes_prompt`, with task text and the last public notes fenced as data) is covered by the task's approval. `contract.rs` is not touched.

Not verified: see `docs/stages/s2085.md`.
