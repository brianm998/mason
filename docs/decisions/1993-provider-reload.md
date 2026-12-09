# 1993: `provider reload` applies a hand edit of providers.toml

Status: accepted (task 2177).

Decision 1816 named `reload` as the call for a hand edit, but nothing called it. Now
`POST /providers/reload` (owner only, as any change; a viewer gets 403 from the LAN guard) calls
`provider_api::reload_as`, replies `{"reloaded": N}`, and on a bad file replies 400 with the
parser's message and changes nothing. `mason provider reload` prints `reloaded N accounts` or the
error and exits non-zero. Each reload is recorded as an owner intervention of kind
`provider_reload`. The route is reachable over the WebSocket `Raw` command like the other
provider routes. Not done: watching the file, a monitor button.
