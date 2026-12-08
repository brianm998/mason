# 1820: a promoting batch is "pushing" and its fold runs are watched

Promote takes seconds when the base is still, so a usual-stay limit for it is meaningless, and a
fold re-check runs real suites. Decision: `promoting` is judged like `verifying` (by its runs'
progress), no phase is called stuck within 10 minutes of its start, and the phase is named
"pushing" because "landing" is the page's name. The sub-step lives in memory only
(`batch_progress::Promote`), display only; nothing decides a verdict from it.
