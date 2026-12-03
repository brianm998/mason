# 1593: the owner can waive a weakening refusal for one exact diff

**Context.** #1581's owner-approved removal of tests was refused at submit three times; the owner's answers were text and nothing the scan read, so the task was reverted.

**Decision.** A waiver is an approved `self_holds` row for the diff hash. Owner identity only. `submit_change` and landing's gate both accept a weakening finding when the hash matches. Any new commit needs a new waiver. Named `waive-weakening` to stay apart from the landing redesign's debt "waive" (#1568).

**Rejected.** Waiving by task (an agent could add changes after approval); letting an answer text count (an agent can fake text).

**Trust.** `selfguard.rs` is PROTECTED (new owner-only waiver path and a gate bypass for the exact approved hash); `attention.rs` and `protect.rs` are only called. Owner approval needed.

**Not verified.** See docs/stages/s1603.md.
