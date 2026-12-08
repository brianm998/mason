# 1881: how a train builds is a committed edit, when it builds is registration

**Decision.** The gear on a configured project opens a sheet with two parts. How a train builds (tag
pattern, version scheme, build-number placement, workflows, assets, notes style, private
destinations) is a Release tab in the Pipeline editor: an edit of `.mason/release.toml` in the draft,
committed (or opened as a PR) by the editor's apply, refused with 409 if the base moved. When it builds
(the nightly time, on-drain, settle, minimum gap, the train) is registration keys of a
`kind = "release"` schedule, set with preview and confirm and no commit.

**Why.** The file travels with the code and needs review; the triggers are the owner's machine
settings and must not need a commit. Using the editor's apply keeps one approval path for the file.

**Consequences.**
- Fields that would orphan issued tags or build numbers are refused once the train has builds.
- Only private destinations are offered; the engine refuses the rest with the parser's own message.
- The page makes `release` schedule rows only; no other schedule kind is created or changed there.
- No CI-gate override policy key was added: it would weaken a gate, so it waits for the owner.
