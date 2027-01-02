# 4805: what counts as the cause of a fix

Context: #5055. The owner wants "well tested, few bugs" as a number.

## Decision

- A cause is recorded only when a fix task is newly filed. A red that joins an existing fix adds
  nothing, since that fix was filed for an earlier break.
- The post-land sites name the batch they know: the only landing of the run (`first_bad`) or the one
  the bisect found (`bisect`). When the bisect gave no answer, nothing is recorded.
- Other filers name the landing that brought the incident's first bad commit (`first_bad`). That is
  where the red was first seen, which can be later than the landing that broke it.
- A batch's row comes with one row per task it landed. Every task of the batch is named.
- A diagnosis with cause `code_defect` or `missing_test` that files a ticket names the landed tasks
  written as `#N` in its summary or the ticket (`batch #N` is not a task).
- Rate: of the tasks landed in the window, those any later fix names (any time), each counted once,
  by the testing level of the causing task. A fix that was canceled does not count.
