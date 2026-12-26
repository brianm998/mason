# 3684: what `latest` means to the installer (SR-14)

Decision: `scripts/install.sh` with `latest` takes the version from the checked `SHA256SUMS`
(exactly one archive line for the machine's target) and never installs one older than the
`mason` in `<prefix>/bin`. An explicit `--version` is the way to go back. No release workflow
change. A first install has no baseline; that is accepted.
