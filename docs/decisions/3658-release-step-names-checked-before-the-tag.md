# 3658: `[release.steps]` names are checked against the workflows before the tag

Task 3857. A green release was recorded failed because `[release.steps]` named a job the
workflow no longer had, and nothing said so.

- `releasable` refuses when no name mapped to `draft` is in a required workflow, or when every
  name of one `destinations:<name>` is in no workflow of the train. Other missing names are notes.
- It never refuses on a doubt (`docs/releases.md`, Steps). A call of a reusable workflow outside
  the repository counts as a doubt: its step names cannot be read, and `[release.steps]` matches
  step names. A local one (`./.github/workflows/`) is read.
- No YAML parser is added. `crates/adapters/src/workflow_names.rs` reads the block style
  workflows are written in and calls anything else not understood, which refuses nothing. The
  price is that such a file is not checked; the `draft` step's reason still names the mapping.
