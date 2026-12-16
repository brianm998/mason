# 2701: diagnose the compile-slot wait before changing it

The red is host-dependent (green on Linux, 900 s timeout on a Mac node) and not reproducible
here. Rather than guess a fix, the test's wait failure now carries the state of both tasks.
The next red names the step each is in and whether either ever reached the test step.
Reproduce: `cargo test -p mason-daemon --test wait_classes -- --exact
two_tasks_behind_one_compile_slot_show_as_one_compile_row` on a Mac.
