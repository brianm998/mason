// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! The key candidates (owner's account, passphrase) and the unlock, which must never see the
//! passphrase.

use mason_daemon::ssh_keys::{list_in, unlock};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn keygen(dir: &Path, name: &str, pass: &str) -> String {
    let f = dir.join(name);
    assert!(std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", pass, "-C", name, "-f"])
        .arg(&f)
        .status()
        .unwrap()
        .success());
    std::fs::read_to_string(dir.join(format!("{name}.pub"))).unwrap()
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn keys_are_marked_for_the_owners_account_and_for_a_passphrase() {
    let d = tempfile::tempdir().unwrap();
    let ssh = d.path().join("ssh");
    std::fs::create_dir(&ssh).unwrap();
    let _plain = keygen(&ssh, "id_plain", "");
    let locked = keygen(&ssh, "id_locked", "s3cret");
    // A stand-in for https://github.com/<owner>.keys
    let web = d.path().join("web");
    std::fs::create_dir(&web).unwrap();
    std::fs::write(web.join("brianm998.keys"), &locked).unwrap();
    std::env::set_var("MASON_GITHUB_URL", format!("file://{}", web.display()));
    std::env::set_var("MASON_GITHUB_SSH", "nobody@127.0.0.1");
    let keys = list_in(&ssh, Some("brianm998"));
    let by = |n: &str| {
        keys.iter()
            .find(|k| k.path.as_ref().is_some_and(|p| p.ends_with(n)))
            .unwrap()
    };
    assert!(by("id_locked").on_owner_account);
    assert!(!by("id_plain").on_owner_account);
    assert!(by("id_locked").encrypted);
    assert!(!by("id_plain").encrypted);
    assert!(
        keys[0].path.as_ref().unwrap().ends_with("id_locked"),
        "the owner's account sorts first"
    );
}

#[test]
fn the_passphrase_is_asked_for_by_ssh_add_and_never_seen_here() {
    let d = tempfile::tempdir().unwrap();
    let askpass = d.path().join("askpass.sh");
    script(&askpass, "echo s3cret");
    let record = d.path().join("record");
    // A stand-in for ssh-add: asks the way ssh-add does, and fails unless the answer is right.
    let fake = d.path().join("ssh-add");
    script(
        &fake,
        &format!(
            "echo \"$SSH_ASKPASS_REQUIRE $@\" > {}\n[ \"$($SSH_ASKPASS 'Enter passphrase')\" = s3cret ] || {{ echo 'bad passphrase' >&2; exit 1; }}",
            record.display()
        ),
    );
    std::env::set_var("MASON_SSH_ADD", &fake);
    let key = d.path().join("id_x");
    std::fs::write(&key, "x").unwrap();
    unlock(&key, Some(&askpass)).unwrap();
    let rec = std::fs::read_to_string(&record).unwrap();
    assert!(rec.starts_with("force "), "{rec}");

    let wrong = d.path().join("wrong.sh");
    script(&wrong, "echo nope");
    let err = unlock(&key, Some(&wrong)).unwrap_err();
    assert!(err.contains("did not add the key"), "{err}");
    // Nothing MASON says or keeps holds the passphrase.
    for text in [&rec, &err, &format!("{:?}", unlock(&key, None))] {
        assert!(!text.contains("s3cret"), "{text}");
    }
}

fn project(root: &Path, id: &str, url: &str, extra: &str) -> mason_daemon::config::ProjectCfg {
    let repo = root.join(id);
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(
        repo.join(".git").join("config"),
        format!("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = {url}\n"),
    )
    .unwrap();
    let text = format!(
        "path = \"{}\"\nbase = \"main\"\ntest = \"true\"\nremote = \"origin\"\n{extra}\n",
        repo.display()
    );
    mason_daemon::config::parse_project(id, &text).unwrap()
}

#[test]
fn an_https_project_without_a_helper_is_flagged_and_helpers_are_scoped_per_remote() {
    mason_landing::git::keep_global_config();
    let d = tempfile::tempdir().unwrap();
    let ok = d.path().join("helper-ok.sh");
    script(
        &ok,
        "cat >/dev/null\necho username=u\necho password=TOPSECRET99",
    );
    let empty = d.path().join("helper-empty.sh");
    script(&empty, "cat >/dev/null\nexit 0");
    let q = |p: &Path| format!("credential_helper = \"!{}\"", p.display());

    let a = project(d.path(), "gca", "https://a.example/o/r.git", &q(&ok));
    let b = project(d.path(), "gcb", "https://b.example/o/r.git", &q(&empty));
    let none = project(d.path(), "gcn", "https://n.example/o/r.git", "");
    let ssh = project(d.path(), "gcs", "git@github.com:o/r.git", "");
    mason_daemon::ssh_keys::apply_registrations(d.path(), [&a, &b, &none, &ssh].into_iter());

    // Each helper is in the config under its own host, none is global.
    let cfg = std::fs::read_to_string(d.path().join("git").join("gitconfig")).unwrap();
    assert!(
        cfg.contains(&format!(
            "[credential \"https://a.example\"]\n\thelper = !{}\n",
            ok.display()
        )),
        "{cfg}"
    );
    assert!(
        cfg.contains(&format!(
            "[credential \"https://b.example\"]\n\thelper = !{}\n",
            empty.display()
        )),
        "{cfg}"
    );
    assert!(!cfg.contains("[credential]"), "{cfg}");

    // No helper: flagged, with the line to add. A working helper and an ssh project: not.
    let t = mason_daemon::ssh_keys::credential_problem_of("gcn").expect("flagged");
    assert!(
        t.contains("gcn") && t.contains("https://n.example/o/r.git"),
        "{t}"
    );
    assert!(t.contains("credential_helper = "), "{t}");
    assert!(mason_daemon::ssh_keys::credential_problem_of("gca").is_none());
    assert!(mason_daemon::ssh_keys::credential_problem_of("gcs").is_none());
    // A helper that gives no password is flagged too; nothing a helper said is repeated.
    let t2 = mason_daemon::ssh_keys::credential_problem_of("gcb").expect("no password");
    assert!(t2.contains("no password"), "{t2}");
    for t in [&t, &t2, &cfg] {
        assert!(!t.contains("TOPSECRET99"), "{t}");
    }

    // Fixed by adding a helper: the next application clears it.
    let none = project(d.path(), "gcn", "https://n.example/o/r.git", &q(&ok));
    mason_daemon::ssh_keys::apply_registrations(d.path(), [&a, &b, &none, &ssh].into_iter());
    assert!(mason_daemon::ssh_keys::credential_problem_of("gcn").is_none());
}
