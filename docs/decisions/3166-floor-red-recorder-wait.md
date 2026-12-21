# 3166: widen the recorder wait, do not drop it

The wait for every request to be recorded is what keeps the `-floor-` assertion sound against a
late request, so the bound is raised to 90 s (above curl's 30 s max-time) instead of removing it.
