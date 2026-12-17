# 2737: the testing pause dialog sends raw commands

The protocol has no typed command for the testing pause, only the HTTP routes of #2811. The
monitor sends them as `Command.raw` (as it does for the daemon update), rather than adding a typed
command, so no daemon change is needed. The daemon still enforces owner rights.

The options view is subscribed only while the dialog is open, scoped with `Subscribe.projects`
so the other views keep their scope. The full test afterwards is shown as required and is not sent:
the daemon always runs it.

Not verified: the daemon's reply to a refused start is shown only through the generic result line.
