# 2661: a strong reviewing model is the first judge of protected changes

Decision: a protected change or weakening finding is judged by a reviewer session on the `strong`
tier before the owner is asked. Approval by the reviewer stands as `reviewer:<model>`; objection,
doubt, failure and a change to the reviewer's own files (`trustreview.rs`, `protect.rs`,
`selfguard.rs`, the `Strong` mapping in `tiers.rs`, the `review` keys in `config.rs`) go to the owner.

- The owner asked for this on 2026-12-15 and approves it at submission.
- `[self] review = "owner"` restores the old order. The `holds = "review"` mode is unchanged.
- A reviewer approval never lets a branch run its own workflows (`submit::workflows_from_branch`).
- A new protected hunk or exact diff voids the approval as it voids the owner's; a rebase with the
  same `p:` hash reuses the verdict.
