# The iOS app

One universal app (iPhone and iPad, portrait and landscape) that watches the daemon and answers its
questions. It pairs with one daemon at a time. Build and upload steps are in `docs/ios-testflight.md`.

## Turn on LAN access

The daemon listens on loopback only until you ask. In `daemon.toml`:

```toml
[lan]
enabled = true
```

Restart `masond`, then `mason lan status` shows the port and certificate fingerprint.

## Pair a phone

Pick one:

- **QR.** In the monitor's Settings, Devices, Pair a device shows a QR. Scan it with the phone's camera,
  or run `mason pair` for the code and `mason://pair` URL (valid 120 s). `mason pair --viewer` makes a viewer.
- **Nearby + code.** The app lists daemons it finds over Bonjour on the same Wi-Fi. Tap one and type the
  code from `mason pair`.
- **Phone request.** Tap Request pairing on a Nearby row. A banner appears on an owner desktop monitor;
  allow it as Owner or Viewer (or Deny). Nothing is typed.

## Away from home

mDNS works only on the home network. Put the Mac and the phone on a private overlay such as Tailscale and
list the Mac's tailnet name in `[lan] hosts` (see "Reaching the daemon away from home" in `docs/install.md`).
Pair again with `mason pair`; the pairing URL then carries the extra hosts and the phone tries each.

## Push notifications

1. In `notify.toml` set the `[apns]` channel: `key_file` (your `.p8`, mode 0600), `key_id`, `team_id` and
   `topic`. The topic is the app's bundle id (default `com.brianm998.mason.ios`).
2. A Debug build registers a sandbox token and a TestFlight or App Store build a production one; the app
   sends the matching `env` with its token, so the daemon picks Apple's matching host.
   The Release entitlements say `production`, the Debug ones `development`.
3. In the app, Settings, Notifications: allow notifications. `mason lan doctor` shows whether `[apns]` is set
   and how many push tokens are registered.

## When the phone cannot find the daemon

Run `mason lan doctor` (`--json` for a list). It checks the listener, bound addresses, certificate
fingerprint, mDNS registration, every pairing-URL host, `[apns]` and the paired devices. Each failing
line has a fix; it exits 1 on any failure. The app's connection pill (reconnecting, unreachable) taps to Retry.

## Revoking a device

`mason devices list` then `mason devices revoke ID` cuts that device off at once. It can pair again only
with a new code.

## Viewer or owner

An owner can answer questions, approve, cancel and pair devices. A viewer only watches: it sees the
same pages but the buttons that change anything are hidden and the daemon refuses them.

## App Store screenshots

`monitor-tool snapshot --appstore --port P --out DIR` (against `masond --demo-manual`) renders the
iPhone 6.9" (1320x2868) and iPad 13" (2064x2752) sets, portrait and landscape, as
`<device>-<orientation>-<page>.png`. They are drawn offscreen with ImageRenderer; nothing opens on screen.
