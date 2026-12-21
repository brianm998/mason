# 3253: WrapLayout uses one row-breaking helper

Decision: measuring and placing share one helper, with a 0.5 pt tolerance on the fit test.
Why: two copies of the break logic disagreed by a fraction of a point and overlapped Change.
