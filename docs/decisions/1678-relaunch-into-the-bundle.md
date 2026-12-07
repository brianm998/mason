# 1678: the runtime moves itself into the bundle, the loader is not replaced

The launchd loader in `bootstrap/` is installed by hand and never updated, so after s1118 only a takeover used the coordinator bundle; a reboot ran `runtimes/<sha>/masond` from the external disk.

- **The runtime does it, not a refreshed loader.** The loader is what rolls a broken build back; replacing it from a build that might be broken has no way back unless a second loader is kept. A runtime that execs the bundle once at start-up needs no change to the loader, works for any loader age, and keeps the loader's crash record (the start is recorded before the exec and the pid and arguments carry over).
- **Failure never blocks a start.** If the bundle cannot be installed or exec'd, the daemon runs where it is, and `daemon:off-bundle` says so.
- **One extra exec** per start from a runtime path; none when already in the bundle.
- **No address-change command for nodes**; the docs say to remove and pair again.
