# 2788: excuse a cut run only when it names tests and all are excused

A timeout that names no test could hide a real failure, so it stays red. With at least one
still-running name and every named test excused, the timeout is the base's, not the task's.
