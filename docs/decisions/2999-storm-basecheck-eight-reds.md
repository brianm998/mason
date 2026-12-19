# 2999: the eight reds of the basecheck storm (#3197)

Rule used (decision 2930): fix code where a merge broke intended behaviour, change a test only
where the behaviour changed on purpose, with the new assertion as tight as the old.

- Code: `batch_progress::start_rounds` clears a batch id's round record in its first round
  (process-wide state keyed by an id that each daemon's store reuses).
- Tests: `auto_retry` moves the head while the task is failed; `landing` uses a 60 s window so the
  lone batch forms after the first batch's search.
- Test replaced: `a_second_different_lint_red_gets_its_own_fix_attempt` is now
  `a_lint_red_the_first_fix_failed_on_goes_to_the_search_and_the_joint_task_is_sent_back`. Since the
  split search (RedOnR: a single task is sent back naming what landed before it), a failed first fix
  is followed by the search, not by a second attempt in the same batch. The new test asserts one
  attempt refused by the gate, one task landed and the other sent back. That a different lint error
  has its own signature stays checked by `fixagent::tests::two_different_lint_reds_have_different_signatures`.
