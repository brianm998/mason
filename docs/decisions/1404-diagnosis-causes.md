# 1404: every diagnosis names a cause from a fixed list

Decision: `submit_diagnosis` requires `cause`, one of `plan_gap`, `misread_task`, `missing_test`,
`code_defect`, `flaky_test`, `base_red`, `environment`, `pipeline_defect` and `other`, and 1 to 10
`evidence_lines` that back it. `other` needs a `cause_note`. This holds for all three shapes: a
card of options, a repeated-red note and a hand-off. `mason report` and the nightly review count
diagnoses per cause.

- The first four causes are the task's own work. The other five keep the rule the old `outside`,
  `base` and `pipeline` had: the recommended option holds a fix-later and a fix-now action.
- The task said any value but `code` needs that pair. It is read as "any cause that is not the
  task's own work": a plan gap or a missing test is put right on the task itself, and the fix-now
  list has no `explore`. The set is one constant (`TASK_OWN_CAUSES`) if the owner wants it narrower.
- A missing cause is refused and is no longer read as `code`.
- Stored rows are not rewritten. A row with no cause, or with `code`, `outside`, `base` or
  `pipeline`, counts as `unlabelled`: the old values do not say which listed cause it was.
- A session that ended without a verdict is not counted. A diagnosis of a cause shared by several
  tasks counts once, under its first task.

Owner approval: `crates/adapter-api/src/contract.rs` is protected. It changes what the step
contract accepts: a missing cause is now refused (a card without one was accepted before), the
four old values are refused, and `evidence_lines` is required.
