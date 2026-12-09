# 1975: file protected-file follow-ups at landing; list unused keys

Status: accepted

A task may not edit `.mason/**`, so work that needs such an edit is split, and the second half was never filed (#500, s781, #1550, #2062).

Decision:

1. The agent states the pending edit in a structured `follow_up {project, file, change}` field of `submit_change`; prose is not parsed. When the task lands, the daemon files it as a proposed task for the named project, linked to the task, once.
2. A test compares the suite and landing keys the parsers accept with those the repository's `.mason/*.toml` set; a key set by none must be listed with a reason in `docs/unused-keys.txt` (under `docs/`, so only the contract change needs the owner).

Consequence: the four keys above are listed as TEMPORARY until their edits land; removing the lines makes the test guard them.
