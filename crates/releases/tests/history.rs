// SPDX-License-Identifier: GPL-3.0-or-later

//! Golden tests of the version and build engine, from recorded tag lists (no network).

use mason_releases::tags::parse_ls_remote;
use mason_releases::*;

const MASON: &str = include_str!("fixtures/valid-mason.toml");
const REELVAULT: &str = include_str!("fixtures/valid-reelvault.toml");
const STAR: &str = include_str!("fixtures/valid-star.toml");

fn train(text: &str) -> Train {
    parse(text).unwrap().trains.remove(0)
}

/// A recorded `git ls-remote --tags` of `tags`, with a peeled line for the annotated ones.
fn ls_remote(tags: &[&str]) -> Vec<String> {
    let mut t = String::new();
    for (i, tag) in tags.iter().enumerate() {
        t.push_str(&format!("{i:040x}\trefs/tags/{tag}\n"));
        t.push_str(&format!("{i:040x}\trefs/tags/{tag}^{{}}\n"));
    }
    parse_ls_remote(&t)
}

fn rec(tag: &str, version: &str, build: u64, public: bool) -> Record {
    Record {
        tag: tag.into(),
        version: version.into(),
        build,
        public,
    }
}

fn drafts_history(thirteen_public: bool) -> Facts {
    Facts {
        remote_tags: ls_remote(&["v3.0.3-11", "v3.0.4-12", "v3.0.4-13", "ci-assets"]),
        records: vec![
            rec("v3.0.3-11", "3.0.3", 11, true),
            rec("v3.0.4-12", "3.0.4", 12, false),
            rec("v3.0.4-13", "3.0.4", 13, thirteen_public),
        ],
        ..Default::default()
    }
}

#[test]
fn mason_with_no_tags_takes_the_version_from_its_files() {
    let p = plan(
        &train(MASON),
        &Facts {
            files_version: Some("0.1.0".into()),
            ..Default::default()
        },
    );
    assert_eq!(p.default_version.as_deref(), Some("0.1.0"));
    // Its floor is 41: build numbers start above it.
    assert_eq!(p.next_build, 42);
    assert_eq!(p.last_public, None);
    assert_eq!(p.newest, None);
    let mut t = train(MASON);
    t.build.floor = None;
    let p = plan(&t, &Facts::default());
    assert_eq!(p.default_version.as_deref(), Some("0.1.0"));
    assert_eq!(p.next_build, 1);
}

#[test]
fn star_follows_the_remote_not_the_stale_local_clone() {
    let remote = ls_remote(&["release/1.0.0", "opencv-prebuilt", "ci-assets"]);
    let facts = Facts {
        remote_tags: remote,
        local_tags: ls_remote(&["release/0.12.7"]),
        script: Some("1.0.1".into()),
        ..Default::default()
    };
    let p = plan(&train(STAR), &facts);
    assert_eq!(p.last_public.as_ref().unwrap().version, "1.0.0");
    assert_eq!(p.newest.as_ref().unwrap().tag, "release/1.0.0");
    assert_eq!(p.default_version.as_deref(), Some("1.0.1"));
    assert_eq!(p.next_build, 1);
    // A store that has seen build 30 raises it.
    let with_store = Facts {
        store_build: Some(30),
        ..facts
    };
    assert_eq!(plan(&train(STAR), &with_store).next_build, 31);
}

#[test]
fn reelvault_legacy_tags_and_its_floor() {
    let mut t = train(REELVAULT);
    t.build.floor = Some(313);
    let p = plan(
        &t,
        &Facts {
            remote_tags: ls_remote(&[
                "v0.3.10",
                "v0.3.11",
                "v0.3.12",
                "v0.3.13",
                "opencv-prebuilt",
            ]),
            ..Default::default()
        },
    );
    assert_eq!(p.last_public.as_ref().unwrap().version, "0.3.13");
    assert_eq!(p.default_version.as_deref(), Some("0.3.14"));
    assert_eq!(p.next_build, 314);
}

#[test]
fn drafts_keep_the_version_until_a_build_is_public() {
    let p = plan(&train(MASON), &drafts_history(false));
    assert_eq!(p.last_public.as_ref().unwrap().version, "3.0.3");
    assert_eq!(p.newest.as_ref().unwrap().tag, "v3.0.4-13");
    assert_eq!(p.default_version.as_deref(), Some("3.0.4"));
    assert_eq!(p.next_build, 42.max(14));

    let mut t = train(MASON);
    t.build.floor = None;
    let p = plan(&t, &drafts_history(false));
    assert_eq!(p.default_version.as_deref(), Some("3.0.4"));
    assert_eq!(p.next_build, 14);
    let p = plan(&t, &drafts_history(true));
    assert_eq!(p.default_version.as_deref(), Some("3.0.5"));
    assert_eq!(p.next_build, 14);
}

#[test]
fn a_tag_without_a_record_is_public_unless_the_provider_says_draft() {
    let mut t = train(MASON);
    t.build.floor = None;
    let mut f = Facts {
        remote_tags: ls_remote(&["v1.0.0-1", "v1.0.1-2"]),
        ..Default::default()
    };
    assert_eq!(plan(&t, &f).default_version.as_deref(), Some("1.0.2"));
    f.provider.insert("v1.0.1-2".into(), false);
    assert_eq!(plan(&t, &f).default_version.as_deref(), Some("1.0.1"));
    // A record outranks the provider.
    f.records.push(rec("v1.0.1-2", "1.0.1", 2, true));
    assert_eq!(plan(&t, &f).default_version.as_deref(), Some("1.0.2"));
}

#[test]
fn the_build_number_counts_every_source_and_never_resets() {
    let mut t = train(MASON);
    t.build.floor = None;
    let f = Facts {
        remote_tags: ls_remote(&["v1.0.0-5"]),
        local_tags: ls_remote(&["v1.0.0-6"]),
        build_files: vec![7],
        records: vec![rec("v1.0.0-8", "1.0.0", 8, false)],
        ..Default::default()
    };
    assert_eq!(plan(&t, &f).next_build, 9);
    let f = Facts {
        store_build: Some(20),
        ..f
    };
    assert_eq!(plan(&t, &f).next_build, 21);
    // A new version does not reset it.
    assert_eq!(plan(&t, &f).check("9.0.0").unwrap().build, 21);
}

#[test]
fn calver_and_script_defaults_come_from_the_facts() {
    let mut t = train(MASON);
    t.version.scheme = Scheme::Calver;
    let f = Facts {
        calver: Some("2026.12".into()),
        ..Default::default()
    };
    let p = plan(&t, &f);
    assert_eq!(p.default_version.as_deref(), Some("2026.12"));
    assert!(p.check("2026.12").is_ok());
    assert_eq!(p.check("2026 12").unwrap_err().rule, Rule::WellFormed);
}

fn checked() -> Plan {
    // 3.0.3 public, 3.0.5 drafts: build 14 is next.
    let mut t = train(MASON);
    t.build.floor = None;
    plan(
        &t,
        &Facts {
            remote_tags: ls_remote(&["v3.0.3-11", "v3.0.5-13"]),
            records: vec![
                rec("v3.0.3-11", "3.0.3", 11, true),
                rec("v3.0.5-13", "3.0.5", 13, false),
            ],
            ..Default::default()
        },
    )
}

#[test]
fn each_rule_refuses_on_its_own_and_names_itself() {
    let p = checked();
    let ok = p.check("3.0.5").unwrap();
    assert_eq!((ok.build, ok.tag.as_str()), (14, "v3.0.5-14"));
    assert!(p.check("3.1.0").is_ok());
    for bad in ["v3.1.0", "3.1", "3.1.0-rc1", "", "x"] {
        assert_eq!(p.check(bad).unwrap_err().rule, Rule::WellFormed, "{bad}");
    }
    let r = p.check("3.0.3").unwrap_err();
    assert_eq!(r.rule, Rule::AboveLastPublic);
    assert!(r.message.contains("3.0.3"), "{}", r.message);
    assert_eq!(p.check("2.9.0").unwrap_err().rule, Rule::AboveLastPublic);
    let r = p.check("3.0.4").unwrap_err();
    assert_eq!(r.rule, Rule::NotBelowNewest);
    assert!(r.message.contains("3.0.5"), "{}", r.message);
}

#[test]
fn a_taken_tag_is_refused_locally_and_on_the_remote() {
    let mut p = checked();
    p.taken.push("v3.1.0-14".into());
    let r = p.check("3.1.0").unwrap_err();
    assert_eq!(r.rule, Rule::TagTaken);
    assert!(r.message.contains("v3.1.0-14"));
    assert!(p.check("3.2.0").is_ok());
    for (name, rule) in [
        ("well-formed", Rule::WellFormed),
        ("above-last-public", Rule::AboveLastPublic),
        ("not-below-newest", Rule::NotBelowNewest),
        ("tag-taken", Rule::TagTaken),
    ] {
        assert_eq!(rule.name(), name);
    }
}

#[test]
fn the_taken_list_holds_local_and_remote_tags() {
    let mut t = train(MASON);
    t.build.floor = None;
    let p = plan(
        &t,
        &Facts {
            remote_tags: ls_remote(&["a"]),
            local_tags: ls_remote(&["a", "b"]),
            ..Default::default()
        },
    );
    assert_eq!(p.taken, vec!["a", "b"]);
}
