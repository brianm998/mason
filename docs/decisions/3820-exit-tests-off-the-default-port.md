# 3820: exit tests do not need the real default port

The machine's own masond holds 7423, so an exit script that must bind it fails there. A
test-config build of masond reads `default_port` and uses it where the built-in default would
apply (no `--port`, no `daemon.toml` port). Production builds do not read it. The value of the
built-in default, 7423, is checked by cargo (`port::port_precedence`), not by binding it.
