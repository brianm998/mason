# 1822: Drafts are watched, never published; cleanup is the owner's command

Status: accepted (stage 2047).

## Decision

- A signature is a `<asset>.minisig` file in the same draft (what MASON's own workflow produces). `require_signed` fails the step for a matched asset without one.
- The watcher asks about `draft` and `superseded` builds, so a superseded draft the owner later publishes becomes `public`. It skips builds without a `ready` or `unconfirmed` outcome: their draft may not exist yet.
- Publishing an older draft supersedes only drafts of the train with a lower build number; a newer draft stays.
- Cleanup deletes only builds recorded `superseded`, re-asks the forge before each delete, and keeps anything now published. It runs only from the owner's command and lists first.
- The asset event is new (`ReleaseAssetRecorded`) so logs written before it decode unchanged.
- The exit script uses three builds, because with two the published older build leaves nothing older to list.
