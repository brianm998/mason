# 1933: The ReelVault pilot is a deterministic rehearsal plus a history fixture

The release setup session is an LLM agent, so nothing can assert on it directly. The pilot is a pure checker over a snapshot of release facts (one finding per hand-list item, linked to an open task that covers it), plus conformance tests of the existing engine on a ReelVault history fixture. The live run stays the owner's. The history fixture is marked reconstructed until the owner records the real one. R1, R2 and R6 are fixed in the real repository and listed so in the pilot doc.
