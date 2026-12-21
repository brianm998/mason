# 3176: joint floor wait bound

Decision: the joint-red test waits an exact 900 s and reports state on timeout, rather than a
longer or shorter number. Same bound as the sibling floor tests; the report makes the next
flake diagnosable. No timing is asserted.
