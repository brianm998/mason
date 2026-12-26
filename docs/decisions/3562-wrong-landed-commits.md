# 3562: which recorded landed commits are wrong

A debt's `landed` commit is wrong when it is on the base's first-parent line and either the oldest merge naming the task's branch has another second parent (that parent replaces it), or no merge names the branch and the task is not `Landed` (it is emptied). A `Landed` task with no merge was fast-forwarded and keeps it.

A paid debt whose `green on <base> at <sha>` lacks the corrected commit is opened again. Debts closed as moot, waived or for another reason are not.

A canceled task's branch head on the first-parent line, named by no merge and committed before the task was filed, is where the branch was cut: it does not keep a debt. The commit time is the only sign that separates it from a fast-forwarded commit of the task's own.
