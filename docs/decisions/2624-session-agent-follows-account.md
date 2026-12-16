# 2624: sessions take their provider from the routed account

Decision: every recovery session resolves its tier mapping and ladder through one helper,
`jobs::session_agent`, using the adapter of the account the task is routed to, not the
project's preferred adapter. Reason: the adapter runs on the account, so a model from another
provider crashes the session at once. The develop path uses the same helper so they cannot
drift. Project-named models (`diagnose_model` and the like) are still used as written.
