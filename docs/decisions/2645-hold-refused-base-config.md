# 2645: hold, don't fail, on a refused base landing file

Status: accepted.

A base `.mason/landing.toml` the running daemon refuses used to fail every waiting task when
no newer build existed. Nothing can land while the file is refused, so failing only loses the
queue. For MASON's own project the landing now holds with an alert and waits for an update.
Non-self projects still fail. Holding loosens nothing.
