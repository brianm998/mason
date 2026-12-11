# 2126: release keys are made with `minisign -G -E`

Decision: setup docs and chat tell the owner to make an Ed25519 key with `minisign -G -E`, because
minisign 2 defaults to SLH-DSA keys that the runner's minisign 0.11 cannot read. The key check names
the problem instead of only printing the tag. #2248 must pin the `RW...` line.
