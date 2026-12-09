# Hosts create repositories through a declared capability (#2112)

Status: accepted.

Creating a repository is a capability (`HostCaps.create_repo`) with trait methods whose default
refuses, so a host that cannot do it needs no code and the wizard offers only hosts that declare it.
An account-level GitHub host (no repository) is built from `(api, token_ref)`; the token is read per
call and never appears in an error. The repository is created empty (`auto_init = false`) so the
first push is MASON's. Plugins opt in by declaring `create_repo`; otherwise the refusal applies.
"Fully local" is not a host and stays the wizard's own choice.
