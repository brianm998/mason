// SPDX-License-Identifier: GPL-3.0-or-later

//! A changed parameter list belongs to one function, not to every function of its name, and
//! only a call that can be to it collides with it (s901876).

use mason_landing::semantic::{between, Kind, Symbols};

/// A diff of one file as one hunk. A line of `body` starts with ` `, `+` or `-`.
fn diff(path: &str, body: &str) -> Symbols {
    Symbols::from_diff(&format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n{body}"
    ))
}

/// A diff that adds `text` to a new file.
fn adds(path: &str, text: &str) -> Symbols {
    let body: String = text.lines().map(|l| format!("+{l}\n")).collect();
    diff(path, &body)
}

/// The labels of the functions `a` changes that `b`'s calls collide with.
fn hit(a: &Symbols, b: &Symbols) -> Vec<String> {
    between(a, b)
        .into_iter()
        .inspect(|f| assert_eq!(f.kind, Kind::Params))
        .map(|f| f.summary)
        .collect()
}

const DEF: &str = "crates/daemon/src/node_exec.rs";
const USE: &str = "crates/daemon/src/ci_watch.rs";

fn call(line: &str) -> Symbols {
    adds(USE, &format!("fn g() {{\n    {line}\n}}\n"))
}

/// `OneNode::new` gains a parameter.
fn one_node() -> Symbols {
    diff(
        DEF,
        " impl OneNode {\n-    pub fn new(a: u8) -> Self {\n+    pub fn new(a: u8, b: u8) -> Self {\n     }\n }\n",
    )
}

const LINT: &str = "changes the parameters of `OneNode::new`";

#[test]
fn a_function_that_is_only_added_beside_others_of_its_name_changes_nothing() {
    // #3986: `OneNode::new` was added to a test module of a file that has two other `new`s.
    let a = diff(
        DEF,
        " impl TempRef {\n     fn new(cwd: &Path) -> Self {\n     }\n }\n #[cfg(test)]\n mod tests {\n     impl FakeNode {\n         fn new(d: u8) -> Self {\n         }\n     }\n+    struct OneNode {\n+        out: u8,\n+    }\n+\n+    impl OneNode {\n+        fn new(output: &'static str) -> OneNode {\n+        }\n+    }\n }\n",
    );
    assert!(a.fns.is_empty(), "{:?}", a.fns);
    for line in ["Mutex::new(x);", "Suite::new(x);", "OneNode::new(x);"] {
        assert!(hit(&a, &call(line)).is_empty(), "{line}");
    }
}

#[test]
fn a_changed_associated_function_is_called_through_its_type() {
    let a = one_node();
    for line in [
        "OneNode::new(1);",
        "crate::node_exec::OneNode::new(1);",
        "OneNode::<u8>::new(1);",
        "T::new(1);",
        "<OneNode as Make>::new(1);",
        "$ty::new(1);",
    ] {
        assert_eq!(hit(&a, &call(line)), [LINT], "{line}");
    }
    for line in [
        "Mutex::new(1);",
        "std::sync::Mutex::new(1);",
        "Vec::<u8>::new();",
        "new(1);",
        "x.new(1);",
    ] {
        assert!(hit(&a, &call(line)).is_empty(), "{line}");
    }
}

#[test]
fn self_and_aliases_are_the_type() {
    let a = one_node();
    let inside = |ty: &str| {
        adds(
            USE,
            &format!("impl {ty} {{\n    fn g() {{\n        Self::new(1);\n    }}\n}}\n"),
        )
    };
    assert_eq!(hit(&a, &inside("OneNode")), [LINT]);
    assert!(hit(&a, &inside("Other")).is_empty());
    for header in [
        "use crate::node_exec::OneNode as Node;\n",
        "use crate::node_exec::{\n    OneNode as Node,\n};\n",
        "type Node = crate::node_exec::OneNode;\n",
    ] {
        let b = adds(USE, &format!("{header}fn g() {{\n    Node::new(1);\n}}\n"));
        assert_eq!(hit(&a, &b), [LINT], "{header}");
    }
}

/// [`one_node`], in the file that declares the type.
fn declared_node() -> Symbols {
    diff(
        DEF,
        " pub struct OneNode {\n     x: u8,\n }\n impl OneNode {\n-    pub fn new(a: u8) -> Self {\n+    pub fn new(a: u8, b: u8) -> Self {\n     }\n }\n",
    )
}

fn node_call(header: &str) -> Symbols {
    adds(
        USE,
        &format!("{header}fn g() {{\n    OneNode::new(1);\n}}\n"),
    )
}

const OWN: &str = "struct OneNode {\n    x: u8,\n}\n";

#[test]
fn another_type_of_the_same_name_is_not_the_changed_one() {
    let a = declared_node();
    for header in [OWN, "use std::process::OneNode;\n"] {
        assert!(hit(&a, &node_call(header)).is_empty(), "{header}");
    }
    // The module an import names may re-export the type.
    for header in [
        "use crate::node_exec::OneNode;\n",
        "use crate::prelude::OneNode;\n",
        "use mason_daemon::OneNode;\n",
        "use crate::*;\n",
    ] {
        assert_eq!(hit(&a, &node_call(header)), [LINT], "{header}");
    }
}

#[test]
fn a_type_declared_away_from_its_impl_is_still_the_type() {
    // `impl Daemon` is in many files, and `Daemon` is imported from the one that declares it.
    let a = one_node();
    for header in ["use crate::node::OneNode;\n", OWN] {
        assert_eq!(hit(&a, &node_call(header)), [LINT], "{header}");
    }
    assert_eq!(hit(&a, &call("crate::node::OneNode::new(1);")), [LINT]);
}

#[test]
fn a_method_is_still_called_with_a_dot() {
    let a = diff(
        DEF,
        " impl OneNode {\n-    pub fn run(&mut self, a: u8) {\n+    pub fn run(&mut self, a: u8, b: u8) {\n     }\n }\n",
    );
    let lint = "changes the parameters of `OneNode::run`";
    assert_eq!(hit(&a, &call("x.run(1);")), [lint]);
    assert_eq!(hit(&a, &call("OneNode::run(&mut x, 1);")), [lint]);
    assert!(hit(&a, &call("run(1);")).is_empty());
    assert!(hit(&a, &call("Other::run(&mut x, 1);")).is_empty());
}

#[test]
fn the_function_of_the_impl_that_changed_is_the_one_reported() {
    let a = diff(
        DEF,
        " impl Alpha {\n-    fn new(x: u8) {}\n+    fn new(x: u8, y: u8) {}\n }\n impl Beta {\n     fn new(x: u8) {}\n }\n+impl Gamma {\n+    fn new() {}\n+}\n",
    );
    assert_eq!(
        hit(&a, &call("Alpha::new(1);")),
        ["changes the parameters of `Alpha::new`"]
    );
    assert!(hit(&a, &call("Beta::new(1);")).is_empty());
    assert!(hit(&a, &call("Gamma::new();")).is_empty());
}

#[test]
fn a_function_that_leaves_its_impl_while_another_of_its_name_stays_is_reported() {
    let a = diff(
        DEF,
        " impl A {\n-    fn new(x: u8) {}\n }\n impl B {\n     fn new(x: u8, y: u8) {}\n }\n",
    );
    assert_eq!(
        hit(&a, &call("A::new(1);")),
        ["changes the parameters of `A::new`"]
    );
}

#[test]
fn a_trait_function_may_be_called_through_any_implementor() {
    let a = diff(
        DEF,
        " trait Node {\n-    fn make(a: u8);\n+    fn make(a: u8, b: u8);\n }\n",
    );
    for line in ["Anything::make(1);", "Node::make(1);"] {
        assert_eq!(hit(&a, &call(line)).len(), 1, "{line}");
    }
}

#[test]
fn a_changed_free_function_is_not_an_associated_one() {
    let a = diff(
        DEF,
        "-pub fn record(a: u8) {}\n+pub fn record(a: u8, b: u8) {}\n",
    );
    for line in [
        "record(1);",
        "node_exec::record(1);",
        "store.record(1);",
        "T::record(1);",
    ] {
        assert_eq!(hit(&a, &call(line)).len(), 1, "{line}");
    }
    let renamed = adds(
        USE,
        "use crate::node_exec::record;\nfn g() {\n    record(1);\n}\n",
    );
    assert_eq!(hit(&a, &renamed).len(), 1);
    assert!(hit(&a, &call("Flaky::record(1);")).is_empty());
}

#[test]
fn a_test_only_function_is_called_only_where_it_is_built() {
    let test_fn = |vis: &str| {
        diff(
            DEF,
            &format!(" #[cfg(test)]\n mod tests {{\n-    {vis}fn helper(a: u8) {{}}\n+    {vis}fn helper(a: u8, b: u8) {{}}\n }}\n"),
        )
    };
    let at = |path: &str| adds(path, "fn g() {\n    helper(1);\n}\n");
    let private = test_fn("");
    assert_eq!(hit(&private, &at(DEF)).len(), 1);
    assert!(hit(&private, &at(USE)).is_empty());
    let shared = test_fn("pub(crate) ");
    assert_eq!(hit(&shared, &at(USE)).len(), 1);
    assert!(hit(&shared, &at("crates/store/src/lib.rs")).is_empty());
    assert!(hit(&shared, &at("crates/daemon/tests/it/x.rs")).is_empty());

    let support = diff(
        "crates/daemon/tests/support/mod.rs",
        "-pub fn helper(a: u8) {}\n+pub fn helper(a: u8, b: u8) {}\n",
    );
    assert_eq!(hit(&support, &at("crates/daemon/tests/it/x.rs")).len(), 1);
    assert!(hit(&support, &at(USE)).is_empty());
}

#[test]
fn braces_in_strings_chars_and_comments_do_not_move_a_function_out_of_its_block() {
    let a = diff(
        DEF,
        " impl A {\n     fn f() {\n         let x = ('{', \"}\"); // }\n         /* { */\n     }\n-    fn new(x: u8) {}\n+    fn new(x: u8, y: u8) {}\n }\n",
    );
    assert_eq!(
        hit(&a, &call("A::new(1);")),
        ["changes the parameters of `A::new`"]
    );
}

#[test]
fn a_hunk_that_does_not_show_the_block_matches_by_name() {
    let a = diff(DEF, "-    fn new(a: u8) {}\n+    fn new(a: u8, b: u8) {}\n");
    assert_eq!(hit(&a, &call("Mutex::new(1);")).len(), 1);
}

/// What `symbols_of` reads from the head's tree: a name a type goes by in a file neither change
/// touches, and a test-support file that another directory includes with `#[path]`.
#[test]
fn names_and_includes_declared_elsewhere_in_the_tree_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    let git = |args: &[&str]| mason_landing::git::run(repo, args).unwrap();
    let write = |path: &str, text: &str| {
        let at = repo.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    };
    let commit = |name: &str| {
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            name,
        ]);
    };
    git(&["init", "-q", "-b", "base"]);
    let makers = "crates/core/src/makers.rs";
    let support = "crates/core/tests/fixtures/f.rs";
    write(
        makers,
        "pub struct A;\nimpl A {\n    pub fn new(x: u8) {}\n}\n",
    );
    write(support, "pub fn fixture(x: u8) {}\n");
    write(
        "crates/core/src/alias.rs",
        "pub use crate::makers::A as Maker;\n",
    );
    write(
        "crates/store/tests/it.rs",
        "#[path = \"../../core/tests/fixtures/f.rs\"]\nmod f;\n",
    );
    commit("base");
    let branch = |name: &str, files: &[(&str, &str)]| {
        git(&["checkout", "-q", "-b", name, "base"]);
        for (path, text) in files {
            write(path, text);
        }
        commit(name);
        mason_landing::semantic::symbols_of(repo, "base", name).unwrap()
    };
    let changes = branch(
        "changes",
        &[
            (
                makers,
                "pub struct A;\nimpl A {\n    pub fn new(x: u8, y: u8) {}\n}\n",
            ),
            (support, "pub fn fixture(x: u8, y: u8) {}\n"),
        ],
    );
    let through = branch(
        "through",
        &[("crates/core/src/x.rs", "fn f() {\n    Maker::new(1);\n}\n")],
    );
    assert_eq!(
        hit(&changes, &through),
        ["changes the parameters of `A::new`"]
    );
    let other = branch(
        "other",
        &[("crates/core/src/y.rs", "fn f() {\n    Mutex::new(1);\n}\n")],
    );
    assert!(hit(&changes, &other).is_empty());
    let includer = branch(
        "includer",
        &[(
            "crates/store/tests/other.rs",
            "fn f() {\n    fixture(1);\n}\n",
        )],
    );
    assert_eq!(
        hit(&changes, &includer),
        ["changes the parameters of `fixture`"]
    );
}
