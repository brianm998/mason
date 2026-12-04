// SPDX-License-Identifier: GPL-3.0-or-later

//! A real run of the real `codex` CLI through the real MCP bridge, with the same code as
//! `mason provider test`. Opt-in by `MASON_REAL_CODEX=1` (it needs a logged-in CLI and spends the
//! account's quota), and never part of the automatic suite. Run it by hand:
//!
//!     MASON_REAL_CODEX=1 cargo test -p mason-adapters --test real_codex -- --nocapture
//!
//! `CODEX_BIN` overrides where the CLI is found (default: `codex` on `PATH`); `RECORD_DIR`
//! receives the scrubbed raw stream as `<dir>/codex/real_*.jsonl`.

use mason_adapters::claude::Dialect;
use mason_adapters::codex::CodexAdapter;
use mason_adapters::smoke;
use std::path::PathBuf;

#[test]
fn a_real_codex_explore_step_submits_a_plan_through_the_real_bridge() {
    // Opt-in at run time: it needs a logged-in CLI and spends quota.
    if std::env::var_os("MASON_REAL_CODEX").is_none() {
        eprintln!("skipped: set MASON_REAL_CODEX=1 to run against the real codex CLI");
        return;
    }
    let state = tempfile::tempdir_in("/tmp").unwrap();
    let bin = std::env::var_os("CODEX_BIN").map_or_else(|| PathBuf::from("codex"), PathBuf::from);
    let adapter = CodexAdapter::new(
        bin,
        env!("CARGO_BIN_EXE_mason-mcp"),
        state.path().join("state"),
    );
    let mut opts = smoke::Options::new(Dialect::Codex);
    opts.deadline = std::time::Duration::from_secs(300);
    opts.record = std::env::var_os("RECORD_DIR").map(PathBuf::from);
    let r = smoke::run(&adapter, &opts, state.path()).unwrap();
    println!("{}", r.render());
    assert!(r.accepted, "{}", r.render());
}
