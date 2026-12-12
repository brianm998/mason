# 2177: An empty bump tags the base

Status: accepted.

When the files already hold the build's version and number, `bump` returns `None`, no commit is
made and the tag goes on the gated base. Failing instead blocked the first release of the version
already in Cargo.toml and every rebuild on a train with no build file.
Alternative: commit an empty commit; rejected, it adds history for no change.
