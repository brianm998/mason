// SPDX-License-Identifier: GPL-3.0-or-later
// Runs after pick.js and a `var FIXTURE = {...};` prelude, concatenated by run-pick-test.sh, so it
// works under node and JavaScriptCore alike. `MasonPick` is the global pick.js sets.
var failures = 0;
function eq(got, want, what) {
  if (got !== want) { failures++; print("FAIL " + what + ": got " + got + ", want " + want); }
}
var UA = {
  macSafari: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15",
  macChrome: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
  winEdge: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0",
  linuxX64: "Mozilla/5.0 (X11; Linux x86_64; rv:127.0) Gecko/20100101 Firefox/127.0",
  linuxArm: "Mozilla/5.0 (X11; Linux aarch64; rv:127.0) Gecko/20100101 Firefox/127.0",
  linuxBare: "Mozilla/5.0 (X11; Linux; rv:127.0) Gecko/20100101 Firefox/127.0",
  iphone: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
  android: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36"
};
var d = MasonPick.detectPlatform;
function os(ua, uad) { return d(ua, uad).os; }
eq(os(UA.macSafari), "mac", "mac safari");
eq(os(UA.macChrome), "mac", "mac chrome");
eq(os(UA.winEdge), "windows", "windows edge");
eq(os(UA.linuxX64), "linux", "linux x64");
eq(os(UA.iphone), "ios", "iphone");
eq(os(UA.android), "android", "android is not linux");
eq(d(UA.linuxX64).arch, "x64", "linux x64 arch");
eq(d(UA.linuxArm).arch, "arm64", "linux arm arch");
eq(d(UA.linuxBare).arch, "unknown", "linux bare arch");
eq(d(UA.linuxBare, { platform: "Linux", architecture: "arm" }).arch, "arm64", "uad arm");
eq(d(UA.linuxBare, { architecture: "x86" }).arch, "x64", "uad x86");
eq(d("", null).os, "unknown", "empty ua");

function names(list) { return list.map(function (x) { return x.name; }).join(","); }
var P = MasonPick.pickAssets;
var v = "1.2.3";
var r = P(d(UA.macSafari), FIXTURE);
eq(r.status, "ok", "mac status"); eq(r.gui.name, "MASON-" + v + "-macos.dmg", "mac gui"); eq(r.cli.name, "mason-" + v + "-macos.pkg", "mac cli");
eq(r.version, v, "version");
r = P(d(UA.winEdge), FIXTURE);
eq(r.gui.name, "MASON-Monitor-" + v + "-windows.msi", "win gui"); eq(r.cli.name, "mason-" + v + "-x86_64-windows-setup.msi", "win cli");
eq(names(r.extras), "mason-" + v + "-x86_64-pc-windows-msvc.zip,SHA256SUMS", "win extras");
r = P(d(UA.linuxX64), FIXTURE);
eq(r.gui.name, "mason-monitor_" + v + "_amd64.deb", "linux gui"); eq(r.cli.name, "mason_" + v + "_amd64.deb", "linux cli");
r = P(d(UA.linuxArm), FIXTURE);
eq(r.gui, null, "linux arm has no gui"); eq(r.cli.name, "mason_" + v + "_arm64.deb", "linux arm cli"); eq(r.status, "partial", "linux arm status");
r = P(d(UA.linuxBare), FIXTURE);
eq(r.gui, null, "unknown arch gui"); eq(r.cli, null, "unknown arch cli");
eq(r.extras.length, 6, "unknown arch lists every linux file");
eq(P(d(UA.iphone), FIXTURE).status, "unsupported", "iphone");
eq(P(d(UA.android), FIXTURE).status, "unsupported", "android");
eq(P(d(UA.macSafari), null).status, "none", "no release");

// A release missing a platform's assets is "unavailable", never another system's file.
function without(re) {
  return { tag_name: FIXTURE.tag_name, assets: FIXTURE.assets.filter(function (a) { return !re.test(a.name); }) };
}
r = P(d(UA.macSafari), without(/macos|apple-darwin/));
eq(r.status, "unavailable", "mac missing"); eq(r.gui, null, "mac missing gui"); eq(r.cli, null, "mac missing cli"); eq(r.extras.length, 1, "mac missing keeps only sums");
r = P(d(UA.winEdge), without(/windows/));
eq(r.status, "unavailable", "windows missing"); eq(r.gui, null, "windows missing gui"); eq(r.cli, null, "windows missing cli");
r = P(d(UA.linuxX64), without(/\.deb$|linux/));
eq(r.status, "unavailable", "linux missing"); eq(r.gui, null, "linux missing gui");
r = P(d(UA.linuxX64), without(/^mason-monitor/));
eq(r.status, "partial", "linux without monitor"); eq(r.gui, null, "linux without monitor gui");
r = P(d(UA.linuxArm), without(/arm64\.deb|aarch64-unknown/));
eq(r.status, "unavailable", "linux arm missing");
r = P(d(UA.winEdge), { tag_name: "v1.2.3", assets: [] });
eq(r.status, "unavailable", "empty assets");

// Build tags: v0.1.0-7 is version 0.1.0, build 7; assets are named without the build.
function pickName(ua, field, rel) { var x = P(d(ua), rel)[field]; return x ? x.name : null; }
function a_build_tag_finds_the_assets_named_without_the_build() {
  var f = FIXTURE_BUILD;
  eq(P(d(UA.macSafari), f).version, "0.1.0", "build tag version");
  eq(P(d(UA.macSafari), f).build, "7", "build tag build");
  eq(pickName(UA.macSafari, "gui", f), "MASON-0.1.0-macos.dmg", "build mac gui");
  eq(pickName(UA.macSafari, "cli", f), "mason-0.1.0-macos.pkg", "build mac cli");
  eq(pickName(UA.winEdge, "gui", f), "MASON-Monitor-0.1.0-windows.msi", "build win gui");
  eq(pickName(UA.winEdge, "cli", f), "mason-0.1.0-x86_64-windows-setup.msi", "build win cli");
  eq(pickName(UA.linuxX64, "gui", f), "mason-monitor_0.1.0_amd64.deb", "build linux gui");
  eq(pickName(UA.linuxX64, "cli", f), "mason_0.1.0_amd64.deb", "build linux x64 cli");
  eq(pickName(UA.linuxArm, "cli", f), "mason_0.1.0_arm64.deb", "build linux arm cli");
  eq(P(d(UA.linuxArm), f).extras[0].name, "mason-0.1.0-aarch64-unknown-linux-gnu.tar.gz", "build linux arm tar");
  eq(P(d(UA.linuxX64), f).extras[0].name, "mason-0.1.0-x86_64-unknown-linux-gnu.tar.gz", "build linux x64 tar");
  eq(P(d(UA.winEdge), f).extras[0].name, "mason-0.1.0-x86_64-pc-windows-msvc.zip", "build win zip");
}
function an_rc_tag_keeps_its_suffix() {
  eq(P(d(UA.macSafari), { tag_name: "v0.2.0-rc1", assets: [] }).version, "0.2.0-rc1", "rc version");
  eq(P(d(UA.macSafari), { tag_name: "v0.2.0-rc1", assets: [] }).build, "", "rc build");
}
function a_plain_tag_still_works() {
  var r = P(d(UA.macSafari), FIXTURE);
  eq(r.version, "1.2.3", "plain version"); eq(r.build, "", "plain build"); eq(r.status, "ok", "plain status");
}
function a_rate_limit_refusal_says_rate_limit_not_unreachable() {
  var t = MasonPick.statusFor({ kind: "rate_limit", reset: 0 });
  eq(/rate limit/.test(t), true, "rate limit text"); eq(/Could not reach/.test(t), false, "not unreachable");
  eq(/resets at/.test(MasonPick.statusFor({ kind: "rate_limit", reset: 1765900000 })), true, "reset time shown");
}
function a_network_failure_says_could_not_reach() {
  eq(/^Could not reach GitHub/.test(MasonPick.statusFor({ kind: "network" })), true, "network text");
  eq(MasonPick.statusFor({ kind: "release", version: "0.1.0", build: "7" }), "Latest release: 0.1.0 (build 7)", "release line");
}
function on_windows_the_monitor_is_first_and_the_daemon_is_a_preview() {
  var r = P(d(UA.winEdge), FIXTURE);
  eq(r.cards.length, 2, "win cards");
  eq(r.cards[0].file.name, "MASON-Monitor-" + v + "-windows.msi", "win monitor first");
  eq(r.cards[0].note, "", "win monitor has no preview note");
  eq(r.cards[1].title, "CLI and daemon (preview)", "win daemon title");
  eq(/cannot run pipeline steps yet/.test(r.cards[1].note), true, "win daemon note");
  eq(/preview/.test(r.cli.label), true, "win msi label");
  eq(/preview/.test(r.extras[0].label), true, "win zip label");
  [UA.macSafari, UA.linuxX64].forEach(function (ua) {
    var o = P(d(ua), FIXTURE);
    eq(o.cards[1].title, "CLI and daemon", "no preview title elsewhere");
    eq(o.cards[1].note, "", "no preview note elsewhere");
  });
  eq(P(d(UA.iphone), FIXTURE).cards.length, 0, "phones get no cards");
}
function tagged(tag) { return { tag_name: tag, assets: [] }; }
function a_live_release_replaces_an_out_of_date_copy() {
  var live = tagged("v0.1.3-20");
  eq(MasonPick.newerRelease(tagged("v0.1.0-7"), live), live, "live replaces old copy");
}
function a_withdrawn_release_falls_back_to_the_live_one() {
  var live = tagged("v0.1.2-19");
  eq(MasonPick.newerRelease(tagged("v0.1.3-20"), live), live, "older live wins");
}
function the_same_release_changes_nothing() {
  eq(MasonPick.newerRelease(tagged("v0.1.3-20"), tagged("v0.1.3-20")), null, "same tag");
}
function no_live_answer_keeps_the_copy() {
  eq(MasonPick.newerRelease(tagged("v0.1.3-20"), null), null, "no answer");
  eq(MasonPick.newerRelease(tagged("v0.1.3-20"), { message: "Not Found" }), null, "no tag_name");
}
a_live_release_replaces_an_out_of_date_copy();
a_withdrawn_release_falls_back_to_the_live_one();
the_same_release_changes_nothing();
no_live_answer_keeps_the_copy();
on_windows_the_monitor_is_first_and_the_daemon_is_a_preview();
a_build_tag_finds_the_assets_named_without_the_build();
an_rc_tag_keeps_its_suffix();
a_plain_tag_still_works();
a_rate_limit_refusal_says_rate_limit_not_unreachable();
a_network_failure_says_could_not_reach();

if (failures) { print(failures + " failure(s)"); throw new Error("pick tests failed"); }
print("pick tests passed");
