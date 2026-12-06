# 1665: release templates

Decision: `templates/release/` holds release workflows the setup agent adapts. They build, sign, verify and upload; MASON creates the draft.

Choices:
- **`dry_run` defaults to true.** A manual dispatch uploads nothing. A tag push (no input) uploads.
- **Signed or nothing.** With signing secrets all set the build is signed and verified before upload. With none set (CLI and Compose templates) the build runs but nothing reaches the draft. A partial set fails the first job naming the gap. Store templates require their secrets.
- **Draft after destinations.** The `draft` job needs the store jobs, so a failed store upload leaves the draft untouched.
- **No binary on store and Android templates.** An `.ipa`, `.pkg`, APK or bundle in a draft would expose the build the store keeps private; only symbols, mapping files and `SHA256SUMS` are attached.
- **Only the `draft` job writes.** Workflow permissions are `contents: read`; `draft` adds `contents: write` and uses `gh release upload --clobber` after checking `isDraft`. No release is created, edited or published; no `make_latest`.
- **Play: internal track only.** Firebase and Play jobs stay off until their secrets exist.

Not verified: see `docs/stages/s1675.md`.
