// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! The `release` update channel against a fake release served from a directory (a
//! `file://` base URL): a good update, a checksum that does not match, a release with no
//! build for this platform, and a downgrade. The tarball holds the real binaries, copied
//! and ad-hoc signed (an unsigned copy deleted while macOS scans it crashes syspolicyd).

use crate::support;
use mason_daemon::release::{asset_name, sha256_hex};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use support::*;

fn run(dir: &Path, prog: &str, args: &[&str]) {
    let st = Command::new(prog)
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(st.success(), "{prog} {args:?}");
}

/// Publish release `ver`. `for_this_platform` false lists only another platform's tarball;
/// `lie` writes a SHA256SUMS that does not match the tarball.
pub(crate) fn publish(s: &Scratch, ver: &str, for_this_platform: bool, lie: bool) {
    let root = s.root.path().join("fake-release");
    let assets = root.join("assets");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("api/releases")).unwrap();
    let top = format!("mason-{ver}-pkg");
    let stage = root.join("stage").join(&top);
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::create_dir_all(&assets).unwrap();
    for (pkg, name) in [
        ("mason-daemon", "masond"),
        ("mason-step-host", "step-host"),
        ("mason-adapters", "mason-mcp"),
        ("mason-adapters", "fake-claude"),
    ] {
        let from = bin(pkg, name);
        let to = stage.join(name);
        std::fs::copy(&from, &to).unwrap();
        if cfg!(target_os = "macos") {
            run(&stage, "codesign", &["-s", "-", "-f", to.to_str().unwrap()]);
        }
    }
    std::fs::write(stage.join("README.md"), "fake").unwrap();
    let name = if for_this_platform {
        asset_name(ver, std::env::consts::OS, std::env::consts::ARCH).unwrap()
    } else {
        format!("mason-{ver}-riscv64-unknown-linux-gnu.tar.gz")
    };
    run(
        &root.join("stage"),
        "tar",
        &["-czf", assets.join(&name).to_str().unwrap(), &top],
    );
    let hash = if lie {
        "0".repeat(64)
    } else {
        sha256_hex(&assets.join(&name)).unwrap()
    };
    std::fs::write(assets.join("SHA256SUMS"), format!("{hash}  {name}\n")).unwrap();
    let url = |n: &str| format!("file://{}/{n}", assets.display());
    let body = json!({
        "tag_name": format!("v{ver}"),
        "assets": [
            {"name": name, "browser_download_url": url(&name)},
            {"name": "SHA256SUMS", "browser_download_url": url("SHA256SUMS")},
        ],
    });
    std::fs::write(root.join("api/releases/latest"), body.to_string()).unwrap();
    std::fs::write(
        s.config_dir.join("update.toml"),
        format!(
            "channel = \"release\"\nrelease_api = \"file://{}/api\"\ncheck_interval_s = 0\n",
            root.display()
        ),
    )
    .unwrap();
}

pub(crate) fn have_minisign() -> bool {
    let ok = Command::new("minisign").arg("-v").output().is_ok();
    if !ok {
        eprintln!("minisign is not installed: signature test skipped");
    }
    ok
}

/// Make a throwaway key pair in `dir` (never committed); returns the public key text.
pub(crate) fn make_key(dir: &Path) -> String {
    let (sk, pk) = (dir.join("k.key"), dir.join("k.pub"));
    // minisign 2 makes another kind of key by default and needs `-E` for the Ed25519 one MASON
    // pins; older versions make only that one and refuse the flag.
    let make = |ed25519: &[&str]| {
        Command::new("minisign")
            .args(["-G", "-W", "-f"])
            .args(ed25519)
            .arg("-s")
            .arg(&sk)
            .arg("-p")
            .arg(&pk)
            .current_dir(dir)
            .output()
            .unwrap()
    };
    let mut made = make(&["-E"]);
    if !made.status.success() {
        made = make(&[]);
    }
    assert!(made.status.success(), "minisign -G: {made:?}");
    let text = std::fs::read_to_string(pk).unwrap();
    text.lines().nth(1).unwrap().trim().to_string()
}

/// Sign the published SHA256SUMS with `key_dir`'s key and list the signature in the release.
pub(crate) fn sign_release(s: &Scratch, key_dir: &Path, tamper: bool) {
    // The daemon verifies the fixture with the same host tool that signs it.
    assert!(clean::expose_host_tool(s.root.path(), "minisign"));
    let root = s.root.path().join("fake-release");
    let assets = root.join("assets");
    let sums = assets.join("SHA256SUMS");
    let sig = assets.join("SHA256SUMS.minisig");
    run(
        key_dir,
        "minisign",
        &[
            "-S",
            "-s",
            key_dir.join("k.key").to_str().unwrap(),
            "-m",
            sums.to_str().unwrap(),
            "-x",
            sig.to_str().unwrap(),
        ],
    );
    if tamper {
        let mut t = std::fs::read_to_string(&sums).unwrap();
        t.push_str("# tampered\n");
        std::fs::write(&sums, t).unwrap();
    }
    let api = root.join("api/releases/latest");
    let mut body: Value = serde_json::from_slice(&std::fs::read(&api).unwrap()).unwrap();
    body["assets"].as_array_mut().unwrap().push(json!({
        "name": "SHA256SUMS.minisig",
        "browser_download_url": format!("file://{}", sig.display()),
    }));
    std::fs::write(api, body.to_string()).unwrap();
}

/// Run `mason update --check` against a daemon that pins `key`.
pub(crate) fn check_with_key(s: &Scratch, key: &str) -> (bool, String) {
    let mut m = s.masond(
        &["--managed", "--healthy-after-ms", "1500"],
        &[("MASON_MINISIGN_PUBKEY", key)],
    );
    s.wait_daemon(&mut m);
    let o = s.mason(&["update", "--check"]);
    (o.status.success(), said(&o))
}

#[test]
fn a_release_signed_with_the_pinned_key_is_accepted() {
    if !have_minisign() {
        return;
    }
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    let kd = tempfile::tempdir().unwrap();
    let key = make_key(kd.path());
    sign_release(&s, kd.path(), false);
    let (ok, text) = check_with_key(&s, &key);
    assert!(ok, "{text}");
}

#[test]
fn an_unsigned_or_badly_signed_release_is_refused_once_a_key_is_pinned() {
    if !have_minisign() {
        return;
    }
    let (ta, tb) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let key = make_key(ta.path());
    let _ = make_key(tb.path());
    // Missing signature.
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    let (ok, text) = check_with_key(&s, &key);
    assert!(!ok && text.contains("unsigned"), "{text}");
    assert!(ready_runtimes(&s).is_empty());
    drop(s);
    // Signed by a different key.
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    sign_release(&s, tb.path(), false);
    let (ok, text) = check_with_key(&s, &key);
    assert!(!ok && text.contains("signature"), "{text}");
    drop(s);
    // SHA256SUMS changed after signing.
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    sign_release(&s, ta.path(), true);
    let (ok, text) = check_with_key(&s, &key);
    assert!(!ok && text.contains("signature"), "{text}");
    assert!(!s.data_dir.join("runtimes/99.0.0").exists());
}

#[test]
fn the_placeholder_key_is_refused_not_trusted() {
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    let (ok, text) = check_with_key(&s, "REPLACE_WITH_MINISIGN_PUBLIC_KEY");
    assert!(!ok && text.contains("not a minisign public key"), "{text}");
}

fn start(s: &Scratch) -> Masond {
    let mut m = s.masond(&["--managed", "--healthy-after-ms", "1500"], &[]);
    s.wait_daemon(&mut m);
    m
}

/// Start a daemon that pins a throwaway key and sign the published release with it: the
/// real key is pinned in the binary, so a release must be signed to be accepted at all.
/// None when minisign is not installed (the test is skipped, as the signature tests are).
fn start_signed(s: &Scratch) -> Option<Masond> {
    if !have_minisign() {
        return None;
    }
    let kd = tempfile::tempdir().unwrap();
    let key = make_key(kd.path());
    sign_release(s, kd.path(), false);
    let mut m = s.masond(
        &["--managed", "--healthy-after-ms", "1500"],
        &[("MASON_MINISIGN_PUBKEY", &key)],
    );
    s.wait_daemon(&mut m);
    Some(m)
}

pub(crate) fn said(o: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn status(s: &Scratch) -> Value {
    serde_json::from_str(&s.mason_ok(&["update", "status", "--json"])).unwrap()
}

fn ready_runtimes(s: &Scratch) -> Vec<String> {
    std::fs::read_dir(s.data_dir.join("runtimes"))
        .map(|d| {
            d.flatten()
                .filter(|e| e.path().join("READY").is_file())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    // The shared helper: the same 120 s and 200 ms as before, and it fails at once when a
    // scratch daemon of this test has exited.
    let r = support::try_wait_for_exact(what, 120, 200, f);
    assert!(r.is_ok(), "{}", r.unwrap_err());
}

#[test]
fn a_newer_release_is_downloaded_verified_tested_and_then_taken_over() {
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, false);
    let Some(_m) = start_signed(&s) else {
        return;
    };
    // --check stops after the self-test: nothing takes over.
    let o = s.mason(&["update", "--check"]);
    let text = said(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.contains("downloaded, verified and passes its self-test"),
        "{text}"
    );
    assert_eq!(ready_runtimes(&s), vec!["99.0.0".to_string()]);
    let v = status(&s);
    assert!(v["running"].is_null() && v["current"].is_null(), "{v:#}");
    // The real thing takes over, and the daemon comes back as the release.
    s.mason_ok(&["update"]);
    wait_for("the release to run", || {
        let o = s.mason(&["update", "status", "--json"]);
        serde_json::from_slice::<Value>(&o.stdout).is_ok_and(|v| v["running"] == "99.0.0")
    });
}

#[test]
fn a_checksum_that_does_not_match_is_refused_and_nothing_is_installed() {
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", true, true);
    let Some(_m) = start_signed(&s) else {
        return;
    };
    let o = s.mason(&["update", "--check"]);
    let text = said(&o);
    assert!(!o.status.success(), "{text}");
    assert!(
        text.contains("checksum") && text.contains("refusing"),
        "{text}"
    );
    assert!(ready_runtimes(&s).is_empty());
    assert!(!s.data_dir.join("runtimes/99.0.0").exists());
    assert!(!s.data_dir.join("runtimes/99.0.0.partial").exists());
    assert!(text.contains("the running daemon is unchanged"), "{text}");
}

#[test]
fn a_release_with_no_build_for_this_platform_is_refused() {
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "99.0.0", false, false);
    let _m = start(&s);
    let o = s.mason(&["update", "--check"]);
    let text = said(&o);
    assert!(!o.status.success(), "{text}");
    assert!(text.contains("no mason-99.0.0-"), "{text}");
    assert!(ready_runtimes(&s).is_empty());
}

#[test]
fn an_older_release_is_a_downgrade_and_is_refused() {
    let s = Scratch::new("true", json!({"steps": {}}));
    publish(&s, "0.0.1", true, false);
    let _m = start(&s);
    let o = s.mason(&["update", "--check"]);
    let text = said(&o);
    assert!(!o.status.success(), "{text}");
    assert!(
        text.contains("downgrade") && text.contains("--rollback"),
        "{text}"
    );
    assert!(ready_runtimes(&s).is_empty());
}

#[test]
fn versions_are_compared_as_numbers() {
    use mason_daemon::update::{check_release_move, Move};
    assert_eq!(
        check_release_move("0.9.0", "0.10.0", false, &[]),
        Ok(Move::Forward)
    );
    assert!(check_release_move("0.10.0", "0.9.0", false, &[]).is_err());
    assert_eq!(
        check_release_move("0.10.0", "0.9.0", true, &[]),
        Ok(Move::Rollback)
    );
    assert_eq!(
        check_release_move("1.0.0", "1.0.0", false, &[]),
        Ok(Move::Same)
    );
    // A source commit is not a release version.
    assert!(check_release_move("deadbeef", "1.0.0", false, &[]).is_err());
}
