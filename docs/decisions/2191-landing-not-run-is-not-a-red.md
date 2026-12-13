# 2191: a "not run" red is not a product red at landing

A runner that stops itself for time proves nothing about any task. The landing ladder holds the
batch with an alert instead of rerunning, blaming and bisecting it. Reruns of the landing exit suite
go by script id. The landing exit suite gets an explicit 20 minute timeout (aligned with #2368).
Owner approval is needed: landing.rs, suites.rs and .mason/mason.toml are protected.
