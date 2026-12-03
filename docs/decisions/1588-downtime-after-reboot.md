# 1588: the pipeline after a reboot with nobody logged in

masond is a launch agent, so it starts only when the owner logs in. FileVault is off and the Mac
waits at the login window after a reboot. Decision for the owner; nothing here is applied.

## Option 1 (built): record and announce

On start, masond compares the boot time with its last liveness beat, records the downtime in
`downtime.log` and alerts with its length and the tasks that lost a host. It reports after the
fact; it does not shorten the outage.

## Option 2: have masond running without a person

- **Automatic login** for the owner's account. Security cost: the login password is stored
  (obfuscated, readable by root) in `/etc/kcpassword`, and anyone with physical access gets the
  full session. With FileVault off, the disk is readable anyway. Keeps everything working: the
  login Keychain unlocks (automatic login with the same password), the Claude login and GUI
  session are there, simulators and offscreen rendering work. Recommended if physical access is
  trusted.
- **A LaunchDaemon (system domain) instead of a launch agent.** Starts at boot without login.
  Cost: no Aqua session, so no simulators, no GUI tools, no ImageRenderer; login Keychain items
  and the Claude login (stored per user session) are unavailable; running as the user needs
  `UserName` in the plist and still has no unlocked login Keychain. Most steps for this project
  would fail or ask for credentials.
- **Hybrid**: a LaunchDaemon only for a tiny watcher that says the coordinator is down. Weaker
  than option 3.

## Option 3: another device says the coordinator has gone quiet

A paired node or the monitor on another device notices missing heartbeats and alerts. Needs no
login change, and covers hangs as well as reboots. Not built; it needs a protocol field and a
decision about which device alerts.

## Recommendation

Automatic login (option 2, first form) plus option 1; add option 3 if hangs without reboot matter.
