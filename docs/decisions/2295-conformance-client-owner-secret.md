# 2295: conformance tools pass --data-dir to talk to a daemon

Conformance clients that call a daemon over loopback must be given `--data-dir`, so they read `owner.secret` and send it. The daemon's loopback guard rejects requests without it. The `--demo` exception is unchanged. Fixed in s1255 (stage s2520).
