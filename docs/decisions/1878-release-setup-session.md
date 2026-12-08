# 1878: the release-setup session is an owner session about a project

A project with no releases gets a chat the owner can leave and come back to. It is an ordinary
owner session (decision 0357) of kind `release-setup`, tied to a project by a new nullable
`owner_sessions.project` column (migration appended after the notes columns), not to a task. One
session is open per project: `start` returns the open one, `open` returns it or reopens the newest
ended one, so the conversation is the same each time.

- **Contract.** `StepKind::ReleaseSetup` is read-only and has no terminal tool: the session ends
  only when the owner ends it or `[sessions] idle_end_h` passes. Its tools are `ask`, `file_task`,
  `setup_progress`, `report_progress` and the read-only state tools. `file_task` files a code task
  through `http::file_request` (the path of `mason task add`, with selfguard's filing rules at
  `TrustSource::OwnerAgent`), or an owner-action task through `owneraction::file` after the same
  `selfguard::check_filing_as`. A refusal goes back to the agent and into the chat; no task is made.
- **Trust.** `contract.rs` is protected and a session that files tasks is a trust change; it needs
  the owner's approval. The agent files at agent trust, never owner trust, so the caps that bound
  work MASON starts for itself apply to it. `selfguard.rs` and `filing.rs` are not changed.
- **Decision cards** asked with `ask` are kept in the chat as a notice (kind `notice`, `what: card`),
  not as attention cards, which belong to a task.
- **Progress** is stored as notices (`what: setup_progress`) and folded when the Releases view is
  built. `first_build` is also derived from a build record made since the session opened. A dry run
  records nothing, so `first_dry_run` is the agent's report only.
- **The card.** With an open session and no trains, the view has setup `SETTING_UP` and one stand-in
  train whose `plan` counts finished steps and whose `outlook` is "step: state · ...". No protocol
  field was added (the Swift protocol file is generated); the clients parse the line.
- **Read-only `gh`** is the session's read-only access and its preamble. No new tool was added.
- **Setup instructions** are a constant placeholder until #1704 supplies them.
