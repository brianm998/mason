# 3283: a placement audit built on the real decision

Context: which suites a node with room takes was spread over several functions and suite files.

Decision: `mason placement audit` runs `place::decide` on `Facts` built with a stand-in node
(unlimited room, macOS host, mode `remote`) instead of restating the rules, so it cannot drift from
placement. It is read only: no node is asked, nothing is spawned, GitHub is not called. No suite
definition or `place.rs` is changed.

Consequence: the audit shows (and `docs/stages/s3530.md` lists) that most of mason's suites go to
GitHub with a node free because the project's default runner is read as the suite's; that is the
next task's subject, and the owner's to approve where it needs a `.mason/` edit.
