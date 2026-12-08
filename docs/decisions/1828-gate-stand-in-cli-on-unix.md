# 1828: the provider_api stand-in CLI is Unix-only

Decision: tests that need a `sh` stand-in CLI with Unix permissions are `#[cfg(unix)]`, as ci.yml already says of Unix-only tests. Windows has no stand-in CLI yet; the portable provider_api tests still run there.
