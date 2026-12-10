# 2008: The running MASON.app claims the mason:// scheme

Status: accepted (task 2200).

## Context

Every bundle `scripts/bundle-monitor.sh` builds declares `CFBundleURLSchemes = mason`, and Launch
Services registers each copy it sees. On the coordinator on 2026-12-09 four bundles claimed the
scheme (a hand build, an earlier daemon-built monitor, the in-place monitor and a leftover test
bundle in `/private/tmp`), and `open mason://releases` started an old monitor with no Releases
page. Nothing ever chose one bundle as the handler; neither monitor install path registers the
monitor, and `prune_monitors` deletes old bundles without unregistering them.

## Decision

- At launch the Swift monitor asks Launch Services which app opens `mason://`
  (`NSWorkspace.urlForApplication(toOpen:)`). When that is another bundle, or none, it registers
  its own bundle (`LSRegisterURL(url, true)`) and makes it the default
  (`NSWorkspace.setDefaultApplication(at:toOpenURLsWithScheme:)`). Only if that call fails does it
  fall back to `LSSetDefaultHandlerForURLScheme` with the bundle id. The URL form comes first
  because every MASON.app has the same bundle id (`org.mason.monitor`), so the bundle-id API
  cannot pick one copy out.
- When this bundle is already the handler, nothing is done. A bare SwiftPM executable (not an
  `.app`) claims nothing.
- The decision is a pure helper in MonitorCore (`URLSchemeClaim.decide`); the Launch Services
  calls sit behind `URLSchemeClaim.Services`, which tests replace. `atLaunch` checks XCTest and
  the opt-out before it builds `Services`, so under tests Launch Services is never asked anything.
- Skipped when XCTest is loaded or `XCTestConfigurationFilePath` is set, and when
  `MASON_MONITOR_NO_URL_CLAIM=1`.
- The work runs off the main thread (Launch Services reads its database from disk); a failure is
  logged with `NSLog`, and the monitor keeps running.
- The exit scripts that build a MASON.app (s12, s96, s224) unregister it (`lsregister -u`, through
  `scripts/tests/lsunregister.sh`) before they delete it, and the ones that start it set the
  opt-out.
- `prune_monitors` (`crates/daemon/src/update.rs`, protected) is unchanged. The claim at launch
  is enough for the running monitor to win: its record is the default whatever stale records
  remain. Unregistering pruned bundles would only tidy the database.

## Not verified

Nothing was run on this Mac: it does not build Swift. Whether
`setDefaultApplication(at:toOpenURLsWithScheme:)` asks the user to confirm for a custom scheme
on macOS 14 was not checked. The API is documented to ask only for some schemes (web
browser and mail), but no one has run it here. The fallback runs only when that call returns
an error, not when it shows a prompt. `lsregister -u` in the exit scripts was not run either.
