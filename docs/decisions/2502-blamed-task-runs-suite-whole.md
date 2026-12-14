# 2502: a task blamed alone by a landing split runs the suite whole once

**Decision.** A landing split that blames a single task, with nobody it interacts with, marks
the red suites for that task. Its next test step runs them whole, with a note naming the batch;
a green step clears the mark.

**Why.** The step's narrowing looks only at what changed since the last green step, so it passed
the same red again and cost another split. A whole run of the suite is cheap next to a split.

**Not done.** Judge send-backs and `park` do not mark.
