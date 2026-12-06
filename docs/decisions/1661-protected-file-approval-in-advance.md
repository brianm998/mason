# 1661: protected file changes can be approved in advance, per task

Decision: in `holds = "owner"` mode the owner may approve a task's protected-only change before it
reaches the gate, with a per-task flag stored in `protected_approvals`. The flag is owner-only, off
by default, durable, and settable until landing.

Why: owner mode stops every protected change, so the pipeline stalls while the owner is away; review
mode never stops, so nothing enforces an approval. The flag lets the owner keep owner mode on and
approve what they already know about.

Choices:
- **A table, not a task field.** `core` stays untouched and a retry or restart keeps the flag;
  `clear_hold` does not touch it.
- **Never a weakening or unreadable change.** Those keep the exact-diff approval and
  `waive-weakening`; an approval given before the diff exists cannot vouch for them.
- **Recorded, not silent.** The hold is written and approved as `<owner> (in advance)`, with the
  files touched, so `mason self` still lists it.
- **Review mode ignores it**, and the response says so.
- **Default and registration unchanged.** Switching mason to `holds = "owner"` is the owner's step
  (see docs/stages/s1671.md).
