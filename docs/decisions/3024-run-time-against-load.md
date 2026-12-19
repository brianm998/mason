# 3024: Fit run time against load per host

Decision: store GitHub units in use and host jobs with every placement sample, and fit a
least-squares line per host and band; use the fitted time for the expected finish.
Why: a node running eight jobs is slower than an idle one; the median hid it.
Not verified: accuracy on real data. A linear fit is the simplest model that shows the effect.
