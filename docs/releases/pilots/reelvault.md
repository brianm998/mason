# Pilot: ReelVault

ReelVault ships desktop (macOS, Linux, Windows), a macOS app, iOS and Android from one
repository. This page is the hand list the rehearsal reproduces and the owner's live-run steps.

## Hand list

| Item | Gap | State in the real repository |
| --- | --- | --- |
| R1 | the bump skips core/Cargo.lock, so the next release fails `--locked` CI | fixed (reelvault #1680) |
| R2 | the bump skips AppVersion.swift (says 0.1.0, wrong repository) | fixed (reelvault #1680) |
| R3 | the iOS build number is fixed at 1 | open |
| R4 | the Android `versionCode` is computed from the version | open |
| R5 | tags carry no build number | open |
| R6 | the Play upload was red for four tags and nobody was told | fixed (reelvault #1681) |
| R7 | each workflow reruns CI | open |
| R8 | unsigned macOS packages can be attached | open |
| R9 | the .ipa and .aab are not attached | open |
| R10 | no checksums and no asset check | open |
| R11 | the draft's privacy link points at a `main` branch that does not exist | open |
| R12 | a manual dispatch uploads to both stores | open |
| R13 | generated notes are empty | open |

The rehearsal (`crates/releases/tests/rehearsal.rs`) uses a synthesized snapshot from before
the fixes, with open tasks for reelvault #1680 (R1, R2) and #1681 (R6), and shows the session
links them instead of filing duplicates. A control snapshot with everything fixed yields none.
In the real repository R1, R2 and R6 are fixed, so the live session should not report them.

## Conformance

`crates/releases/tests/conformance.rs` runs the engine on `reelvault-history.txt`: last public
release, default version, a build number above the Play floor, and landed counts per train for
both ReelVault fixtures against a scope filter written independently of the engine.

**The history fixture is reconstructed, not recorded** (no network in the develop session).

## Live-run steps

1. Re-record the history, read-only: `git ls-remote --tags https://github.com/brianm998/ReelVault.git`
   and `git log --first-parent --name-only --format=%H%x09%s v<last-public>..<sha>`. Replace the
   `## tags` and `## log` sections of `reelvault-history.txt`, set `floor:` to the current Play
   `versionCode`, and recompute the `## expected` counts with `git log -- <scope>` per train.
   Run `bash scripts/exit/s2158.sh`.
2. Run the release setup session on ReelVault from MASON.
3. Check it reports R3-R5 and R7-R13, and does not report R1, R2 or R6 as gaps.
4. Check it files no task duplicating reelvault #1680 or #1681.
5. Nothing is uploaded to a store during the session; check no store build appeared.
