# 2789: lint red signature carries its errors

Decision: include the lint error signature and places in the fix-attempt signature, via
`signature_with(.., detail)`, keeping `fixagent` free of landing internals. `landing.rs` is
protected and this changes when a fix attempt runs, so it needs the owner's approval.
