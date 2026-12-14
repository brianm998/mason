# 2560: direct landings get a batch tier from init

Context: solo-fast's landing.toml had no tier, so batches went verifying -> promoting with no
test of the merged tree (wifi_failover, djukebox).

Decision: init and the wizard append `[[tier]] name = "batch"` with the kept suites for any
template lacking a tier; doctor warns on a direct landing without one. Existing files are left
alone.
