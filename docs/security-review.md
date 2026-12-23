# Security review against the threat table (2026-12-22)

An internal review of the "Threats and answers" table in [DESIGN.md](DESIGN.md) Part 22, made
before a beta. An automated agent did it by reading the code. It is **not an outside audit**,
nothing was penetration tested, and no exploit was run.

## Scope

- Commit: `3de3f14af8e2d270f399cc77a5c6280f3bfdf380` (`origin/develop`).
- Date: 2026-12-22.
- Every row of the table, with extra care for: prompt injection through issues, comments and CI
  logs; the contract socket and its token; the loopback and LAN HTTP routes and pairing; what a
  plugin may do after approval; and the signature checks of the updater and `install.sh`.
- Findings already filed by the 2026-12-11 review (tasks #2371 to #2425) are not repeated.

## What held up

- The loopback port needs the owner secret, a loopback `Host` and no browser `Origin`
  (`crates/daemon/src/loopback.rs`); each route has a rule for who may call it
  (`crates/core/src/access.rs`).
- The LAN listener takes only paired device tokens, stored as SHA-256 and revocable; pairing
  codes are eight digits, live 120 seconds and back off (`crates/daemon/src/lan.rs`). A pairing
  request grants nothing by itself (`crates/daemon/src/pair_request.rs`).
- Every contract socket requires a token for its session
  (`crates/daemon/src/contract_token.rs`).
- Outside text is fenced with a random nonce (`crates/daemon/src/prompts.rs`).
- An extension is read from the base commit, runs only when its content hash is approved, and
  the approved bytes are the bytes run (`crates/daemon/src/plugins.rs`).
- The release updater and `install.sh` verify a minisign signature against a pinned key before
  they believe `SHA256SUMS`, and refuse an unsigned release (`crates/daemon/src/release.rs`,
  `scripts/install.sh`).
- Fork pull requests run CI with `pull_request`. The one `pull_request_target` workflow checks
  out nothing (`.github/workflows/dependabot-issues.yml`).

## Findings

"Where" is a file and line at the commit above. "Decision" is the owner's choice of 2026-12-22:
fix, or accept for the beta. A fix is filed as a task and is not made by this review.

### SR-01 (High): agent sessions have no sandbox by default

- Severity: High.
- Attacker starts: writing text an agent reads (an issue, a comment, a CI log, a dependency).
- Where: `crates/adapters/src/sandbox.rs:15`, `crates/daemon/src/loopback.rs:10`.
- Already published: DESIGN.md Part 22 and
  [decision 3396](decisions/3396-sandbox-default.md). An agent runs as the owner's user, so it
  can read what the owner can read, including credentials and the daemon's owner secret.
- Decision: accept for the beta, with the limit stated to users.

### SR-02 (Medium): checks and suites run outside any sandbox

- Severity: Medium.
- Attacker starts: getting code into a task's worktree through the agent.
- Where: `crates/daemon/src/runenv.rs:3`.
- Already published: DESIGN.md Part 22. The environment is allow-listed, but the code runs as
  the owner even when the project's agent sessions are sandboxed.
- Decision: fix.

### SR-03 (Low): an approved extension inherits the daemon's whole environment

- Severity: Low.
- Attacker starts: writing an extension the owner then approves.
- Where: `crates/plugins/src/host.rs:75`.
- The extension process is started without the allow-list that checks and suites get, so it
  receives the daemon's `SSH_AUTH_SOCK` and any tokens in the daemon's environment.
- Decision: fix.

### SR-04 (Low): releases carry no Sigstore signature and no SBOM

- Severity: Low.
- Attacker starts: tampering with the build or its hosting.
- Where: `.github/workflows/release.yml:762` (minisign only).
- Already published: DESIGN.md Part 22.
- Decision: accept for the beta.

### SR-05 (Low): the self-hosted runner check matches one word only

- Severity: Low.
- Attacker starts: opening a pull request that changes a workflow.
- Where: `scripts/exit/s00.sh:16`.
- The check refuses the text `self-hosted` in a workflow. A runner named only by a custom label or
  a group is not caught, and a pull request can change the check along with the workflow.
  Repository settings on GitHub were not examined.
- Decision: fix.

### SR-06 (Low): secrets are removed from stored text by pattern only

- Severity: Low.
- Attacker starts: causing a tool or build to print a credential in a shape the redactor does
  not know.
- Where: `crates/core/src/redact.rs:66`, `crates/daemon/src/provider_api.rs:401`.
- Already published: DESIGN.md Part 22. Provider credentials live in environment files.
- Decision: accept for the beta.

### SR-07 (Info): the self-update builds the base branch without a signature

- Severity: Info.
- Attacker starts: able to push to the base branch of the repository a daemon updates from.
- Where: `crates/daemon/src/update.rs:622`.
- Only a project with `[self]` does this. Its trust is the branch and the new build's self-test.
- Decision: accept for the beta.

### SR-08 (Info): the one-line installer is not itself verified

- Severity: Info.
- Attacker starts: controlling where the script is downloaded from.
- Where: `docs/install.md:28`.
- This is the usual limit of `curl | bash`. The script verifies what it downloads.
- Decision: accept for the beta.

### SR-09 (Info): a host on the LAN can hold off pairing

- Severity: Info.
- Attacker starts: on the same network, with LAN access turned on.
- Where: `crates/core/src/access.rs:19`.
- A flood of wrong codes voids the live codes, by design, so that guessing does not work.
- Decision: accept for the beta.

### SR-10 (Info): fencing outside text is advice to a model, not a barrier

- Severity: Info.
- Attacker starts: writing text an agent reads.
- Where: `crates/daemon/src/prompts.rs:140`, `crates/daemon/src/cifiles.rs:46`.
- CI logs and artifacts saved for a task are read as files, labelled as data and not fenced.
- Decision: accept for the beta.

## Withheld

A finding that can be exploited and is not fixed is not described here. The owner has the
details. Each is listed by number and severity only. The owner chose to fix all of them.

- SR-11 (High): withheld
- SR-12 (High): withheld
- SR-13 (Medium): withheld
- SR-14 (Low): withheld

## Not examined

- The node listener and protocol, and remote runs on GitHub.
- The Swift and Compose clients, push and other notification channels.
- Windows and Linux behaviour, including the Bubblewrap sandbox.
- Whether the macOS sandbox profile and the network allow-list proxy hold against a hostile
  command.
- Owner chat sessions and what their transcripts serve.
- The release workflows beyond their signing steps, the packages they build, and the
  repository's settings on GitHub (branch protection, environment reviewers, secret scopes).
- Dependencies' own code. `cargo deny` was not run for this review.
