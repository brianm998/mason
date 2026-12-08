# 1779: the notice button follows `action`, not `target`

Decision: a banner whose `action` is `notice:<project>/<name>` gets a button that calls the daemon's act route, for owners only; `target` is ignored for it. The result is held in the model (`noticeResult`) and cleared by the view after a few seconds; the row is never dismissed by the client.

Why: the daemon clears the row when the extension's next check finds nothing to do, so the client must not guess. One in-flight action at a time (`noticeWorking`) keeps the result unambiguous.

Trust: `clients/features.toml` is protected (client parity); the new feature entry needs the owner's approval.
