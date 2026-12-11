# 2149: Production push comes from the Release entitlements file

Status: accepted.

The entitlement said `development` and a comment claimed the export sets production. Export re-signing
is not something this repository controls or tests, so each configuration now names its own file
(Debug `development`, Release `production`). The workflow archives Release, so it needs no change.
Alternative: an `-exportArchive` override in the protected workflow; rejected as needing owner approval for no gain.
