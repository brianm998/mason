// SPDX-License-Identifier: GPL-3.0-or-later

//! The per-session token of every contract socket (task 2379).
//!
//! A contract socket answers whoever connects, and every step runs as the owner's user, so one
//! step could call `submit_review` on another's socket. Each socket now requires a token on
//! every request line. A step run's is its run token (`principal::make_token`); any other
//! session (refine, health, chat, release setup, ...) gets one for its own socket name
//! (`principal::make_session_token`). Both are recomputed from the owner secret, so nothing is
//! stored and a daemon takeover keeps them.
//!
//! This stops a call by accident or by a careless script. A deliberate agent can still read
//! another session's token (`ps -E`, the `mcp.json`) until steps are sandboxed; the token makes
//! that deliberate, and the first refusal per session is logged with the caller's pid.

use crate::daemon::Daemon;
use mason_adapter_api::contract::ContractHandle;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// `t<task>r<run>` with an optional `m<n>` and `-alt`: the key of a step's own session.
fn step_run_of(stem: &str) -> Option<u64> {
    let rest = stem.strip_prefix('t')?;
    let (task, rest) = rest.split_once('r')?;
    if task.is_empty() || !task.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = rest.strip_suffix("-alt").unwrap_or(rest);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (run, tail) = rest.split_at(digits);
    if run.is_empty() {
        return None;
    }
    let tail_ok = tail.is_empty()
        || tail
            .strip_prefix('m')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if !tail_ok {
        return None;
    }
    run.parse().ok()
}

/// The token for the socket at `sock`, from the owner `secret`.
pub fn token_for_socket(secret: &str, sock: &Path) -> String {
    let stem = sock
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    match step_run_of(stem) {
        Some(run) => crate::principal::make_token(secret, run),
        None => crate::principal::make_session_token(secret, stem),
    }
}

/// Make the sockets directory private to the owner (mode 0700).
pub fn private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn log_first_refusal(c: &ContractHandle, sock: &Path) {
    let name = sock.display().to_string();
    c.set_on_refused(Arc::new(move |pid| {
        tracing::warn!(
            socket = %name,
            peer_pid = ?pid,
            "a call to this contract socket carried no valid token for its session"
        );
    }));
}

/// What every production contract server uses in place of `ContractHandle::serve`.
pub trait ServeSession {
    fn serve_session(&self, d: &Daemon, sock: &Path) -> io::Result<()>;
}

impl ServeSession for ContractHandle {
    fn serve_session(&self, d: &Daemon, sock: &Path) -> io::Result<()> {
        if let Some(dir) = sock.parent() {
            private_dir(dir)?;
        }
        let secret = crate::loopback::load_or_create(&d.cfg.data_dir)?;
        self.set_token(token_for_socket(&secret, sock));
        log_first_refusal(self, sock);
        self.serve(sock)
    }
}

/// For a session that has no daemon (the offline prompt replay): a random token of its own.
pub fn serve_with_fresh_token(c: &ContractHandle, sock: &Path) -> io::Result<()> {
    let bytes = crate::lan::random_bytes(24)?;
    c.set_token(bytes.iter().map(|b| format!("{b:02x}")).collect());
    log_first_refusal(c, sock);
    c.serve(sock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_step_session_gets_its_run_token_and_another_session_its_own() {
        let s = "ab".repeat(32);
        let t = |n: &str| token_for_socket(&s, &PathBuf::from(format!("/x/{n}.sock")));
        assert_eq!(t("t5r7"), crate::principal::make_token(&s, 7));
        assert_eq!(t("t5r7m2"), crate::principal::make_token(&s, 7));
        assert_eq!(t("t5r7-alt"), crate::principal::make_token(&s, 7));
        assert_eq!(t("t5r7m2-alt"), crate::principal::make_token(&s, 7));
        // Sessions of the same run that are not the step's own get a token of their own.
        for n in [
            "t5r7repair",
            "t5r7second",
            "t5r7crit",
            "refine5x1",
            "chat3x2",
        ] {
            assert_ne!(t(n), crate::principal::make_token(&s, 7), "{n}");
            assert!(t(n).starts_with('s'), "{n}");
        }
        assert_ne!(t("t5r7crit"), t("t5r7val"));
        assert_ne!(t("t5r7"), t("t5r8"));
    }

    #[test]
    fn every_production_contract_server_sets_a_token() {
        // `serve` alone leaves a socket open to any caller: production code goes through
        // `serve_session`. Only this module and the contract crate itself call `serve`.
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut bad = vec![];
        for e in std::fs::read_dir(&src).unwrap().flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "rs") || p.ends_with("contract_token.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            for (i, l) in text.lines().enumerate() {
                let code = l.split("//").next().unwrap_or("");
                if code.contains(".serve(") {
                    bad.push(format!("{}:{}", p.display(), i + 1));
                }
            }
        }
        assert!(bad.is_empty(), "serve without a token: {bad:?}");
    }
}
