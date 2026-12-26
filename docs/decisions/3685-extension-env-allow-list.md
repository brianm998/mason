# 3685: an extension starts from the allow-listed environment

Task #3811 (security review SR-03). An approved extension inherited the daemon's whole environment, `SSH_AUTH_SOCK` and tokens included.

**Decision** An extension's environment is cleared and filled from `runenv::from_process`, the allow-list checks, suites and scripts already use, so there is one list. A variable beyond it is declared in the manifest as `needs = ["env:NAME"]`. The manifest is inside the approved folder hash, so no separate approval record is needed. `MASON_*` names cannot be declared.

**Trade-off** An extension that read a credential (or any variable off the list, such as a proxy setting or `SSH_AUTH_SOCK`) from the daemon's environment stops getting it until its manifest declares it and the owner approves the new hash. A MASON older than this change refuses a manifest with `needs` as an unknown key.
