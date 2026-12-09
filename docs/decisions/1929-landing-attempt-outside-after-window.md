# 1929: the landing attempt is outside the after window

Decision: the after measure in `close_loops` counts only attempts strictly after the Landed event.

Reason: the landing step records its own green attempt in the same millisecond as Landed. It is not
evidence about the fix, and counting it made the result depend on timing.
