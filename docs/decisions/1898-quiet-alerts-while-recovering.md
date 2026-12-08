# 1898: hold the failed alert while recovery acts; circling is a notice

The owner was told twice of what the pipeline was already handling. `failed:<id>` is now held
while the failure's latest recovery row is a wait for an auto-retry, or a session/attached row
with a diagnosis running or held, until a card or hand-off exists. A held condition that is no
longer live (a dead session) raises the alert as before, so nothing stays silent for good.
`circling:<id>` uses the existing monitor-only kind `notice` once a repeat diagnosis ran for the
same failing set, and stays `needs_you` when none ran or the recovery handed off. The key and
the monitor place are unchanged. Only alert timing changes; which cards reach the owner does not.
