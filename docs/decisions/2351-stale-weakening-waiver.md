# 2351: A stale weakening waiver is not acknowledged

A waiver covers one diff hash. A re-asked `weakening` question is replayed with the earlier
answer only while a waiver covers the branch's current head and hash; otherwise the owner is
asked afresh. A waived branch is not merged with the base at step start unless it conflicts.
Carrying a waiver over for base merges (item 2 of #2617) is left for the owner's decision.
