# 2113: validate the minisign key in check-secrets

A malformed key used to fail only in the last job (`upload`) after 25 minutes. check-secrets now
checks shape and test-signs, so the failure is at the start. A set-but-broken key fails a dry run
too. The logic lives in a script so it can be tested. Touches `.github/workflows/**` (protected):
owner approval needed.
