# 4793: a CI warning gate's red is blamed by line, never by file

A red whose every failed job lists only new compiler warnings is blamed on the members that
wrote the listed lines. Blaming by file, as the lint blame does, would send back a member for a
warning on a line it never wrote.

Nobody is blamed, and the ladder goes on, when: a line is no member's; a path fits none or
several files of the tree; the list holds fewer or more lines than its header counts; or a job
also shows a failed test, a compile error or a panic.
