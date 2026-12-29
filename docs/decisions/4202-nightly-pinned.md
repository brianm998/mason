# 4202. Let a nightly release pin a green commit

A red tip can cost a whole night even when earlier work passed CI. Keep the
ordinary tip build when the tip is green and the base is clear. If CI is
running, wait while another scheduler tick fits before the last safe start.
Otherwise consider the newest green commit among the remote base's first
30 first-parent commits, including the tip. It must advance the newest
build with work beyond release bumps. Count tickets only through that commit
from the last ready build. With no eligible work, wait and show why.

Share one branch listing per project for ten minutes, even on failure.
GitHub returns up to 100 recent runs, so a busy branch can leave older
commits without evidence. Adapters without branch listings check only the
tip. The listing helps select a candidate. The release gate still checks
the chosen commit's own CI and membership on the remote base.

In window mode `on`, the scheduler owns the start time. An enabled
`after_run` schedule takes precedence over fixed times for the same train.
Only the exact commit its named run passed can be selected.

Keep decision 3988's pinned build and bump rules. Record scheduler pins as
`nightly-pinned` and independent named-run starts as `after-run`. Both use
the existing base SHA field, including on resume. A bump can advance the
base only when the pinned commit is still its head.
