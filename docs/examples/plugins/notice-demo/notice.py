#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""An example MASON notice plugin: JSON-RPC 2.0 over stdio, one object per line.

Methods: initialize, notice.check, notice.act, shutdown. `notice.check` is asked every five
minutes (and after a command schedule of the project); while it answers `show: true` the
notification bar shows `text` with a button titled `action_label`. The button runs `notice.act`
on the coordinator.

Here the notice shows while `<project_dir>/.notice-demo/pending` exists, with its first line
as the text; the button writes `<project_dir>/.notice-demo/acted`. A file named `broken` in
that folder makes the check crash, which shows what MASON does with a failing notice (it keeps
the last answer, and raises an alert after three failures in a row).
"""
import json
import os
import sys


def reply(id_, result=None, error=None):
    msg = {"jsonrpc": "2.0", "id": id_}
    if error is not None:
        msg["error"] = error
    else:
        msg["result"] = result
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def folder(params):
    return os.path.join(params.get("project_dir", "."), ".notice-demo")


def check(params):
    if os.path.exists(os.path.join(folder(params), "broken")):
        sys.exit(3)
    pending = os.path.join(folder(params), "pending")
    if not os.path.isfile(pending):
        return {"show": False}
    with open(pending, encoding="utf-8") as f:
        text = (f.readline().strip() or "something to review")
    return {"show": True, "text": text, "detail": f"Read from {pending}.", "action_label": "Review"}


def act(params):
    os.makedirs(folder(params), exist_ok=True)
    with open(os.path.join(folder(params), "acted"), "a", encoding="utf-8") as f:
        f.write("acted\n")
    return {"ok": True, "message": "marked as reviewed"}


def main():
    for line in sys.stdin:
        if not line.strip():
            continue
        req = json.loads(line)
        method, id_ = req.get("method"), req.get("id")
        if method == "initialize":
            reply(id_, {
                "protocol": 3,
                "name": "notice-demo",
                "version": "1.0.0",
                "provides": ["notice:demo"],
                "config_schema": {"type": "object"},
            })
        elif method == "notice.check":
            reply(id_, check(req.get("params", {})))
        elif method == "notice.act":
            reply(id_, act(req.get("params", {})))
        elif method == "shutdown":
            reply(id_, None)
            return
        else:
            reply(id_, error={"code": -32601, "message": f"no such method {method}"})


if __name__ == "__main__":
    main()
