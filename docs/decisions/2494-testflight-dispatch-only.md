# 2494: TestFlight is started by dispatch only

A tag push plus MASON's dispatch started two runs per build; the second upload was refused as a
duplicate. The push trigger is removed, the same as for `release.yml` (#2551). A pushed tag alone
no longer starts TestFlight; manual runs use `workflow_dispatch`.
