# 2201: one loopback owner secret, checked only on the loopback listener

Decision: every request on the loopback port must carry the contents of `<data_dir>/owner.secret` in `x-mason-secret`, a loopback `Host` with the bound port, and no browser `Origin`. The guard is a layer in `serve_until`, not in `router()`, because the LAN listener serves the same router behind its own token. A `--demo` daemon skips only the secret: its data is invented, and the conformance tools and about a dozen exit scripts reach it by port alone. `POST /hooks/github` is exempt from the secret only, as its credential is the HMAC.

Why not more: this keeps browsers, rebinding hosts and cross-site forms out. A process running as the owner can still read the file, and telling owner, agent and device apart is a later task.

Unverified: the Swift and Compose clients against a live daemon, and that URLSession and OkHttp add no `Origin`.
