// SPDX-License-Identifier: GPL-3.0-or-later

//! Semantic overlaps (#2926) from fixture diffs: no git, no daemon.

use mason_landing::semantic::{
    against_sites, against_sites_in, against_sites_warned, between, scan_literals, Kind, Symbols,
};
use std::collections::BTreeSet;

/// A diff of one file with the whole of it as one hunk: `old` and `new` are full texts, lines
/// shared by both are context.
fn diff(path: &str, old: &str, new: &str) -> String {
    let (o, n): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut body = String::new();
    let (mut i, mut j) = (0, 0);
    while i < o.len() || j < n.len() {
        if i < o.len() && j < n.len() && o[i] == n[j] {
            body.push_str(&format!(" {}\n", o[i]));
            i += 1;
            j += 1;
        } else if j < n.len() && !o[i..].contains(&n[j]) {
            body.push_str(&format!("+{}\n", n[j]));
            j += 1;
        } else {
            body.push_str(&format!("-{}\n", o[i]));
            i += 1;
        }
    }
    format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,{} +1,{} @@\n{body}",
        o.len(),
        n.len()
    )
}

const TASK_OLD: &str = "pub struct Task {\n    pub id: u64,\n    pub title: String,\n}\n";
const TASK_NEW: &str =
    "pub struct Task {\n    pub id: u64,\n    pub title: String,\n    pub approved_text: String,\n}\n";

fn sites(path: &str, text: &str, name: &str) -> Vec<mason_landing::semantic::Site> {
    let lines: Vec<(usize, bool, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, false, l))
        .collect();
    let only: BTreeSet<String> = [name.to_string()].into();
    scan_literals(path, &lines, Some(&only))
}

#[test]
fn a_field_added_to_a_struct_breaks_an_exhaustive_destructure_in_the_base() {
    let sym = Symbols::from_diff(&diff("crates/core/src/task.rs", TASK_OLD, TASK_NEW));
    assert_eq!(
        sym.structs["Task"].added,
        ["approved_text".to_string()].into()
    );
    let base = "fn f(t: Task) {\n    let Task { id, title } = t;\n}\n";
    let found = against_sites(&sym, &sites("crates/store/src/snapshot.rs", base, "Task"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, Kind::Literal);
    let m = found[0].message();
    assert!(m.contains("adds `approved_text` to `Task`"), "{m}");
    assert!(m.contains("crates/store/src/snapshot.rs:2"), "{m}");
}

#[test]
fn a_literal_with_a_rest_or_with_the_new_field_is_not_found() {
    let sym = Symbols::from_diff(&diff("a.rs", TASK_OLD, TASK_NEW));
    let rest = "let t = Task {\n    id: 1,\n    title: s,\n    ..Default::default()\n};\n";
    assert!(against_sites(&sym, &sites("b.rs", rest, "Task")).is_empty());
    let pat = "let Task { id, .. } = t;\n";
    assert!(against_sites(&sym, &sites("b.rs", pat, "Task")).is_empty());
    let full = "Task { id: 1, title: s, approved_text: a }\n";
    assert!(against_sites(&sym, &sites("b.rs", full, "Task")).is_empty());
    let missing = "Task { id: 1, title: s }\n";
    assert_eq!(
        against_sites(&sym, &sites("b.rs", missing, "Task")).len(),
        1
    );
}

#[test]
fn definitions_impls_and_return_types_are_not_sites() {
    let text = "pub struct Task {\n    id: u64,\n}\nimpl Task {\n}\nimpl Drop for Task {\n}\nfn f() -> Task {\n    todo!()\n}\n";
    assert!(sites("b.rs", text, "Task").is_empty());
}

#[test]
fn unrelated_structs_with_the_same_field_name_do_not_collide() {
    let sym = Symbols::from_diff(&diff("a.rs", TASK_OLD, TASK_NEW));
    let other = "Other { id: 1, title: s }\nTaskList { id: 1 }\n";
    assert!(against_sites(&sym, &sites("b.rs", other, "Task")).is_empty());
    assert!(against_sites(&sym, &sites("b.rs", other, "Other")).is_empty());
}

#[test]
fn a_struct_of_the_same_name_declared_in_the_site_s_own_file_is_not_the_changed_one() {
    // #2409: a field added to the scheduler's `Holder` was matched against `nodewait.rs`, which
    // declares and builds its own `Holder`.
    let old = "pub struct Holder {\n    pub label: String,\n}\n";
    let new = "pub struct Holder {\n    pub label: String,\n    pub interactive: bool,\n}\n";
    let sym = Symbols::from_diff(&diff("crates/scheduler/src/plan.rs", old, new));
    assert_eq!(
        sym.structs["Holder"].defined_in,
        ["crates/scheduler/src/plan.rs".to_string()].into()
    );
    let own = "pub struct Holder {\n    pub label: String,\n    pub since: u64,\n}\nfn f() -> Holder {\n    Holder { label: s, since: 0 }\n}\n";
    assert!(against_sites(&sym, &sites("crates/daemon/src/nodewait.rs", own, "Holder")).is_empty());
    // The changed struct's own file still breaks, and so does a qualified literal of it beside a
    // local struct of the same name, and a file that only imports it.
    let same = "pub struct Holder {\n    pub label: String,\n}\nfn f() {\n    let h = Holder { label: s };\n}\n";
    assert_eq!(
        against_sites(&sym, &sites("crates/scheduler/src/plan.rs", same, "Holder")).len(),
        1
    );
    let qualified =
        "struct Holder {\n    x: u8,\n}\nfn f() {\n    mason_scheduler::Holder { label: s };\n}\n";
    assert_eq!(
        against_sites(&sym, &sites("crates/daemon/src/x.rs", qualified, "Holder")).len(),
        1
    );
    let imported = "use mason_scheduler::Holder;\nfn f() {\n    Holder { label: s };\n}\n";
    assert_eq!(
        against_sites(&sym, &sites("crates/daemon/src/y.rs", imported, "Holder")).len(),
        1
    );
}

#[test]
fn a_literal_a_task_adds_collides_with_a_field_another_task_adds() {
    let a = Symbols::from_diff(&diff("crates/core/src/task.rs", TASK_OLD, TASK_NEW));
    let b = Symbols::from_diff(&diff(
        "crates/daemon/src/diagcause.rs",
        "fn f() {\n}\n",
        "fn f() {\n    let t = Task {\n        id: 1,\n        title: s,\n    };\n}\n",
    ));
    let found = between(&a, &b);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0]
        .message()
        .contains("crates/daemon/src/diagcause.rs:2"));
    assert_eq!(between(&b, &a), found);
}

#[test]
fn two_tasks_adding_the_same_proto_field_number_collide() {
    let old = "message Build {\n  string id = 1;\n  int32 n = 12;\n}\n";
    let a = Symbols::from_diff(&diff(
        "schemas/mason.proto",
        old,
        "message Build {\n  string id = 1;\n  int32 n = 12;\n  string a = 13;\n}\n",
    ));
    let b = Symbols::from_diff(&diff(
        "schemas/mason.proto",
        old,
        "message Build {\n  string id = 1;\n  int32 n = 12;\n  bool b = 13;\n}\n",
    ));
    let found = between(&a, &b);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, Kind::ProtoNumber);
    assert!(found[0].message().contains("13"));
    assert!(found[0].message().contains("Build"));
}

#[test]
fn a_proto_number_in_another_message_or_a_different_number_does_not_collide() {
    let old = "message A {\n  string id = 1;\n}\nmessage B {\n  string id = 1;\n}\n";
    let a = Symbols::from_diff(&diff(
        "s.proto",
        old,
        "message A {\n  string id = 1;\n  int32 x = 13;\n}\nmessage B {\n  string id = 1;\n}\n",
    ));
    let b = Symbols::from_diff(&diff(
        "s.proto",
        old,
        "message A {\n  string id = 1;\n}\nmessage B {\n  string id = 1;\n  int32 x = 13;\n}\n",
    ));
    let c = Symbols::from_diff(&diff(
        "s.proto",
        old,
        "message A {\n  string id = 1;\n  int32 x = 14;\n}\nmessage B {\n  string id = 1;\n}\n",
    ));
    assert!(between(&a, &b).is_empty());
    assert!(between(&a, &c).is_empty());
}

#[test]
fn a_parameter_added_to_a_function_collides_with_a_new_call_in_another_task() {
    let a = Symbols::from_diff(&diff(
        "crates/store/src/flaky.rs",
        "pub fn record_flaky_in(db: &Db, name: &str) {\n    go();\n}\n",
        "pub fn record_flaky_in(db: &Db, name: &str, at: u64) {\n    go();\n}\n",
    ));
    assert!(a.fns.contains("record_flaky_in"));
    let b = Symbols::from_diff(&diff(
        "crates/daemon/src/x.rs",
        "fn g() {\n}\n",
        "fn g() {\n    store.record_flaky_in(&db, n);\n}\n",
    ));
    let found = between(&a, &b);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, Kind::Params);
    assert!(found[0].message().contains("crates/daemon/src/x.rs:2"));
}

#[test]
fn a_multi_line_parameter_list_and_an_unchanged_one_are_told_apart() {
    let old = "fn f(\n    a: u8,\n    b: u8,\n) {\n}\n";
    let new = "fn f(\n    a: u8,\n    b: u8,\n    c: u8,\n) {\n}\n";
    assert!(Symbols::from_diff(&diff("a.rs", old, new))
        .fns
        .contains("f"));
    let same = "fn f(\n    a: u8,\n    b: u8,\n) {\n    x();\n}\n";
    assert!(Symbols::from_diff(&diff("a.rs", old, same)).fns.is_empty());
}

#[test]
fn a_function_a_task_adds_is_not_a_parameter_change() {
    let a = Symbols::from_diff(&diff(
        "a.rs",
        "fn x() {\n}\n",
        "fn x() {\n}\nfn y(a: u8) {\n}\n",
    ));
    assert!(a.fns.is_empty());
}

#[test]
fn a_return_type_with_a_path_is_not_a_site() {
    let text = "fn f() -> a::b::S {\n    todo!()\n}\nfn g() -> a::Map<K, V>::S {\n}\nimpl Drop for a::b::S {\n}\n";
    assert!(sites("b.rs", text, "S").is_empty());
}

#[test]
fn a_path_qualified_literal_is_still_a_site() {
    let text = "fn f() {\n    let x = a::b::S { f: 1 };\n}\n";
    assert_eq!(sites("b.rs", text, "S").len(), 1);
}

#[test]
fn a_struct_name_inside_a_string_literal_is_not_a_site() {
    let text = "fn f() {\n    let m = format!(\"S {x} is\");\n    let r = r#\"S {x}\"#;\n    let q = '\"';\n    let k = \"a \\\" S {y}\";\n    let s = S { f: 1 };\n}\n";
    let found = sites("b.rs", text, "S");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].line, 6);
}

#[test]
fn a_string_across_lines_hides_its_names() {
    let text = "fn f() {\n    let m = \"first\n S {x}\n\";\n    let s = S { f: 1 };\n}\n";
    let found = sites("b.rs", text, "S");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].line, 5);
}

#[test]
fn unchanged_repeat_is_the_same_head_with_the_same_findings() {
    use mason_landing::semantic::unchanged_repeat;
    let f = vec!["a".to_string()];
    assert!(unchanged_repeat(Some(("h", &f)), "h", &f));
    assert!(!unchanged_repeat(Some(("h", &f)), "g", &f));
    assert!(!unchanged_repeat(Some(("h", &f)), "h", &["b".to_string()]));
    assert!(!unchanged_repeat(None, "h", &f));
    assert!(!unchanged_repeat(Some(("h", &[])), "h", &[]));
}

const CTX_OLD: &str = "pub struct Ctx {\n    pub a: u8,\n}\n";
const CTX_NEW: &str = "pub struct Ctx {\n    pub a: u8,\n    pub b: u8,\n}\n";

#[test]
fn a_ctx_of_another_module_is_not_the_changed_one() {
    let sym = Symbols::from_diff(&diff("crates/daemon/src/views.rs", CTX_OLD, CTX_NEW));
    let own = "struct Ctx {\n    x: u8,\n}\nfn f() {\n    Ctx { x: 1 };\n}\n";
    assert!(against_sites(&sym, &sites("crates/daemon/src/jobs.rs", own, "Ctx")).is_empty());
    let qualified = "fn f() {\n    ci_watch::Ctx { x: 1 };\n}\n";
    assert!(against_sites(&sym, &sites("crates/daemon/src/k.rs", qualified, "Ctx")).is_empty());
    let imported = "use crate::ci_watch::Ctx;\nfn f() {\n    Ctx { x: 1 };\n}\n";
    assert!(against_sites(&sym, &sites("crates/daemon/src/k.rs", imported, "Ctx")).is_empty());
    let ours = "fn f() {\n    views::Ctx { a: 1 };\n}\n";
    assert_eq!(
        against_sites(&sym, &sites("crates/daemon/src/k.rs", ours, "Ctx")).len(),
        1
    );
}

#[test]
fn a_returned_reference_is_not_a_site() {
    let text = "fn node(g: &Graph, id: u64) -> &Node {\n}\nfn m(g: &mut Graph) -> &mut Node {\n}\nfn l<'a>(g: &'a Graph) -> &'a Node {\n}\n";
    assert!(sites("b.rs", text, "Node").is_empty());
    let lit = "fn f() {\n    let n = &Node { id: 1 };\n}\n";
    assert_eq!(sites("b.rs", lit, "Node").len(), 1);
}

#[test]
fn a_glob_import_of_another_module_is_a_warning_not_a_finding() {
    let sym = Symbols::from_diff(&diff("crates/daemon/src/views.rs", CTX_OLD, CTX_NEW));
    let glob = "use crate::ci_watch::*;\nfn f() {\n    Ctx { x: 1 };\n}\n";
    let (found, warned) = against_sites_warned(&sym, &sites("crates/daemon/src/k.rs", glob, "Ctx"));
    assert!(found.is_empty());
    assert_eq!(warned, ["crates/daemon/src/k.rs:3".to_string()]);
}

const FACTS_OLD: &str = "pub struct Facts {\n    pub a: u8,\n}\n";
const FACTS_NEW: &str = "pub struct Facts {\n    pub a: u8,\n    pub b: u8,\n}\n";

fn facts_sym() -> Symbols {
    Symbols::from_diff(&diff(
        "crates/core/src/project_health.rs",
        FACTS_OLD,
        FACTS_NEW,
    ))
}

fn facts_in(uses: &str) -> Vec<mason_landing::semantic::Site> {
    let text = format!("{uses}fn f() {{\n    let x = Facts {{ a: 1 }};\n}}\n");
    sites("crates/daemon/src/introspect.rs", &text, "Facts")
}

#[test]
fn a_crate_root_glob_does_not_import_a_module_it_does_not_reexport() {
    let s = facts_in("use mason_core::*;\nuse mason_core::introspect::*;\n");
    assert!(against_sites(&facts_sym(), &s).is_empty());
}

#[test]
fn a_glob_of_the_changed_structs_module_is_reported() {
    let s = facts_in("use mason_core::project_health::*;\n");
    assert_eq!(against_sites(&facts_sym(), &s).len(), 1);
}

#[test]
fn an_explicit_use_of_the_changed_struct_is_reported() {
    let s = facts_in("use mason_core::project_health::Facts;\n");
    assert_eq!(against_sites(&facts_sym(), &s).len(), 1);
}

#[test]
fn an_unresolved_bare_name_is_still_reported() {
    let s = facts_in("");
    assert_eq!(against_sites(&facts_sym(), &s).len(), 1);
}

#[test]
fn a_crate_root_glob_matches_a_reexported_module() {
    let s = facts_in("use mason_core::*;\n");
    let re: BTreeSet<String> = ["project_health".to_string()].into();
    assert_eq!(against_sites_in(&facts_sym(), &s, &re).len(), 1);
    assert!(against_sites_in(&facts_sym(), &s, &BTreeSet::new()).is_empty());
}
