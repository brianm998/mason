# 1712: Version and build engine

Status: implemented in task 1685.

- **Pure engine, daemon facts.** The rules live in `crates/releases` and take their input as
  data (tags, records, provider visibility, file values, floor, hook output). The daemon does
  every read and runs the hooks (60 s limit; a failing hook is an error, never a silent skip).
- **Tags by pattern.** A tag is an anchored match of the train's `tag` or `legacy_tags`
  pattern (`{version}` = `X.Y.Z`, `{build}` = digits). Plain semver would read `-17` as a
  pre-release.
- **N.** The newest build is the highest build number's; with no numbers (a legacy history)
  the highest version.
- **Records.** Public and superseded records count as public; a record outranks the
  provider. A tag with neither is public.
- **No remote.** A project with no remote uses its local tags as the history; with a remote,
  an unreadable remote is an error (the remote is the authority).
- **Cargo.lock.** A Cargo.toml write changes the lock's entries that have no `source` and the
  old version, then reads back; no such entry is an error.
- **Crash lookup.** Core cannot see `mason-releases`, so the daemon fills the train's tag
  names into `revision_candidates_with`; `revision_candidates` is unchanged.
- `calver` default is the UTC date as `YYYY.MM.DD`.
- **A library target for the client.** `mason release version`'s wording (`format_version`)
  is in `crates/cli/src/lib.rs`, which gives `mason-pipeline` a library target. Without one,
  a test step that picks the whole package (here, because `cli/src/release.rs` is newer than
  the coverage map) runs `cargo test -p mason-pipeline --doc` through `scripts/test-shard.py`,
  and cargo refuses that ("no library targets found"). That made the suite red with no test
  failing. Patching `test-shard.py` was tried and dropped: the suite's own command names that
  file, so the patch made every run pick the whole workspace, and on a node that runs it
  serially it took more than the 60-minute limit. The harness should still learn that a
  binary-only package has no doc tests (filed as a proposal); this does not depend on that.
