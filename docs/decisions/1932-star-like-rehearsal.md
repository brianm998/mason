# A star-like rehearsal fixture and a live-run checklist (#1708)

Status: accepted. No protected path changed.

An agent working a MASON task cannot run a live session on another project, so the pilot has two
parts. The in-repo part is a fourth rehearsal fixture in #1704's harness with Star's hand-listed gaps
(H1 to H8), synthesized and not copied from any repository, so the check is repeatable and leaks
nothing. Evidence is checked mechanically: each finding names a fixture file and line, and the test
reads the line. The owner's part is `docs/releases/pilots/star.md`: the hand list, the live run from
the Releases page, and a comparison table; each gap the live run misses becomes a follow-up to
`prompts/release-setup.md` or `templates/release/`.

The scripted agent means the case cannot show that the model finds the gaps; only the live run can.
Not verified: a live LLM run, a live Star session, the Star repository itself.
