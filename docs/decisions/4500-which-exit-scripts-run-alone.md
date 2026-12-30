<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4500: which exit scripts run alone

The landing exit scripts run four at a time (`jobs = 4` on `exit-scripts-landing`), in one checkout
with one `target/`. A script carries `# mason: alone` when it:

- builds the daemon into `target/debug` without `mason-daemon/test-config` (`cargo build --workspace`):
  it swaps `masond` under the test daemons of other scripts;
- runs Gradle or `xcodebuild`: two runs share one build directory and its test results;
- changes files of the checkout, or moves `clients/swift/.build`;
- looks at processes or files of the whole machine that another script can also make.

Not marked: cargo and SwiftPM calls, which wait on their build directory's lock; daemons on port 0
with their own data and config directories; builds with a `--target-dir` of their own.

A new script of one of the marked kinds needs the line. Nothing checks that.
