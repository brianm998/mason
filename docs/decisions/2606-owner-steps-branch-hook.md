# 2606: the task-bound steps hook is set last

Decision: `run_session` attaches `attach_hosts_for(.., Some(task))` after the state tools,
because `set_steps_hook` keeps only the last hook and the state tools set one without a task.
