# 3196: a payment's runner lease follows the running suite

Decision: release and re-ask per suite, rather than `Lease::shrink`, because a later suite may
need more units than the first and shrink cannot grow. Cost: a payment may wait again between
suites; its rank is unchanged. Not verified end to end against a fake GitHub (see s3443).
