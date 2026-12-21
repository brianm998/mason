# 3229: fold a long pick to the eight-run budget, allowing inexact prefixes

Decision: run a binary whole for a long pick only when even module-level prefixes do not fit
eight runs. Inexact prefixes run extra tests but far fewer than the whole binary; the landing
batch still runs the workspace whole.
