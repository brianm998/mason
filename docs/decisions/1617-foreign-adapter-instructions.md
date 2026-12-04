# 1617: project rules for adapters that do not read them

Status: accepted (task 1632).

Decision: capability flags in `AgentCaps` say what a CLI reads by itself. What it does not read goes in the prompt: the instruction file inside the fence for outside text (limit 16000 characters, the block says when it cut), and for skills an index plus a read-only copy of the bodies under the task directory. An adapter without a pre-tool hook is guarded by its sandbox and the egress proxy; the doctor says so.

Why the prompt: it is the one channel every CLI reads. Why a fence: the file comes from the repository, so it is data and cannot change MASON's rules.

Consequence: a project with both `CLAUDE.md` and `AGENTS.md` gives codex `CLAUDE.md` in the prompt and `AGENTS.md` through its own reading. `prompts.rs` is protected: owner approval.
