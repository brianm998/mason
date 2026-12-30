<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4500: which exit scripts run alone

The landing exit scripts run four at a time (`jobs = 4` on `exit-scripts-landing`), in one checkout
with one `target/`. A script carries `# mason: alone` when it:

- builds the daemon into `target/debug` without `mason-daemon/test-config` (`cargo build --workspace`):
  it swaps `masond` under the test daemons of other scripts;
- runs Gradle or `xcodebuild`: two runs share one build directory and its test results;
- changes files of the checkout, or moves `clients/swift/.build`;
- looks at processes or files of the whole machine that another script can also make.

Not marked: cargo calls, which wait on their build directory's lock; daemons on port 0 with their
own data and config directories; builds with a `--target-dir` of their own.

SwiftPM does not wait: two builds in one `.build` end with "database is locked" or "fatalError"
(stage s4528). Scripts that call `e2e_env` take turns at `swift` through its lock and need no mark.
Any other script that runs `swift` in `clients/swift` does.

A new script of one of the marked kinds needs the line. Nothing checks that.
