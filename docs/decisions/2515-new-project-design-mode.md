<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2515: New Project design mode gates Create on an approved STARTUP.md

Status: accepted.

The owner starts projects by working a detailed specification with an LLM and only then filing
tasks from it; the wizard let Create run on a brief alone.

Decision:

- The session has a mode, `skeleton` (today's behaviour, the default) or `design`, kept in the
  brief under `_mode` where the agent cannot write it.
- In design mode Create needs `STARTUP.md` approved by the owner. Approval is bound to the file's
  SHA-256, so any edit after approval or proposal returns the state to `draft`; the gate is
  checked again at Create.
- The owner may fall back to a skeleton (the spec stops gating) or cancel (the existing end
  endpoint removes the scratch directory).
- The spec checker is textual and daemon-side, so the agent cannot claim readiness by assertion.

Consequences: planning tasks from the spec after Create, and the client and CLI screens, are later
tasks that build on `_mode` and `_spec`.
