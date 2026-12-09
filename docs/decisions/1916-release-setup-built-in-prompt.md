# Release setup: a built-in prompt, overridable per project (#1704)

Status: accepted. No protected file changed (`prompts.rs`, `contract.rs`, `protect.rs` untouched).

The reviewed draft ships as `prompts/release-setup.md`, compiled in. A project overrides it with
`.mason/prompts/release-setup.md` on its base commit (read with the existing `load_pack_file`; an
uncommitted edit is ignored). Corrections to the draft: the review header and task numbers are gone;
`ask_owner` is the `ask` tool; owner tasks are `file_task` kind `owner_action`; progress goes through
`setup_progress` (no `setup-status` command exists); `--notes-only` is dropped; the open-task list is
put into the prompt by the daemon (the CLI has no per-project task list); secret names are the ones the
templates read.

`file_task` returns "linked to open task #N" for a title equal after normalisation to an open task of
the project, and files nothing.

The rehearsal is deterministic and lives in the `it` binary, not in `prompts_eval`: that has no
release-setup step and grades with an LLM. The scripted agent files tasks; the test compares exact
sets, so it guards the filing path, the de-duplication and the secret hygiene, not the model's choices.
