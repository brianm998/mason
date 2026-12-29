// SPDX-License-Identifier: GPL-3.0-or-later

//! The environment of a command the daemon runs for a task: a check (`run_check`, the landing
//! re-test), a test-step suite, a script step. Built from nothing, from an allow-list, so that
//! code an agent wrote into its worktree does not inherit the daemon's `SSH_AUTH_SOCK`,
//! `GH_TOKEN` or a cloud key (s2923). A node's job uses the same base names
//! ([`BASE_NAMES`], `node_run::job_env`). Where the project turns its OS sandbox on, a command
//! run on this machine is wrapped in it too ([`sandboxed_argv`], s3934).

use mason_adapters::sandbox::{self, NetworkPolicy, SandboxPolicy};

/// Variables copied from the parent when it has them (and they are not empty).
pub const BASE_NAMES: [&str; 12] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "DEVELOPER_DIR",
    "JAVA_HOME",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
];

/// Other names a build or test legitimately reads, copied from the parent.
const TOOL_NAMES: [&str; 6] = ["TERM", "TZ", "SDKROOT", "CI", "RUSTFLAGS", "RUST_BACKTRACE"];

/// Prefixes copied too: locale, the toolchain's tuning (`CARGO_TARGET_DIR`, `RUST_LOG`) and
/// MASON's own facts and test knobs (`MASON_TEST_WORLDS`).
const PREFIXES: [&str; 4] = ["LC_", "CARGO_", "RUST", "MASON_"];

/// A name that looks like a credential is never copied by prefix, whatever it starts with.
fn looks_secret(name: &str) -> bool {
    let u = name.to_ascii_uppercase();
    [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "PRIVATE",
        "SSH_",
        "API_KEY",
    ]
    .iter()
    .any(|w| u.contains(w))
}

/// The environment for a command: `PATH` (the parent's, with the usual tool directories),
/// the base and tool names, prefixed names, the `env:` needs the suite declared, then
/// `given` (what the daemon composed for this run: it wins). `parent` reads the daemon's own
/// environment.
pub fn clean_env(
    parent: &dyn Fn(&str) -> Option<String>,
    given: &[(String, String)],
    needs: &[String],
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = vec![];
    let mut put = |k: &str, v: String| {
        env.retain(|(n, _)| n != k);
        env.push((k.to_string(), v));
    };
    let home = parent("HOME").unwrap_or_default();
    put(
        "PATH",
        crate::node_run::job_path(None, &home, &parent("PATH").unwrap_or_default()),
    );
    for k in BASE_NAMES.iter().chain(TOOL_NAMES.iter()) {
        if let Some(v) = parent(k).filter(|v| !v.is_empty()) {
            put(k, v);
        }
    }
    for k in parent_names() {
        if PREFIXES.iter().any(|p| k.starts_with(p)) && !looks_secret(&k) {
            if let Some(v) = parent(&k).filter(|v| !v.is_empty()) {
                put(&k, v);
            }
        }
    }
    if let Some((k, v)) = mason_platform::process::coverage_profile(parent) {
        put(&k, v);
    }
    let mut needed = vec![];
    crate::node_run::pass_needed_env(&mut needed, needs, parent);
    for (k, v) in needed {
        put(&k, v);
    }
    for (k, v) in given {
        put(k, v.clone());
    }
    env
}

/// The daemon's own environment, for a command it runs here.
pub fn from_process(given: &[(String, String)], needs: &[String]) -> Vec<(String, String)> {
    clean_env(&|k| std::env::var(k).ok(), given, needs)
}

/// `argv` under the sandbox of `policy`; unchanged without one. A sandbox whose binary is not
/// installed, or which cannot enforce the project's allowlist, is an error: the command never
/// runs unsandboxed. Under an allowlist `env` is pointed at the proxy.
pub fn sandboxed_argv(
    argv: Vec<String>,
    env: &mut Vec<(String, String)>,
    policy: Option<&SandboxPolicy>,
) -> Result<Vec<String>, String> {
    let Some(p) = policy else { return Ok(argv) };
    sandbox::require_in(p.kind, std::env::var_os("PATH").as_deref())?;
    let argv = sandbox::wrap_argv(argv, p)?;
    if let NetworkPolicy::Proxy { port, .. } = &p.network {
        let url = format!("http://127.0.0.1:{port}");
        for k in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
            env.retain(|(n, _)| n != k);
            env.push((k.to_string(), url.clone()));
        }
        for k in ["NO_PROXY", "no_proxy"] {
            env.retain(|(n, _)| n != k);
            env.push((k.to_string(), String::new()));
        }
    }
    Ok(argv)
}

fn parent_names() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .collect()
}

/// The `env:` needs of the suites a step runs (or of one suite).
pub fn needs_of_suites<'a>(
    suites: impl IntoIterator<Item = &'a mason_testing::Suite>,
) -> Vec<String> {
    suites.into_iter().flat_map(|s| s.needs.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runenv_drops_inherited_secrets() {
        let base: Vec<(&str, &str)> = vec![
            ("PATH", "/usr/bin"),
            ("HOME", "/Users/o"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
            ("GH_TOKEN", "x"),
            ("AWS_SECRET_ACCESS_KEY", "y"),
            ("FOO", "bar"),
            ("BAZ", "no"),
        ];
        let parent = |k: &str| {
            base.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        };
        // The process names are not consulted for prefixes in this call: `parent_names` reads
        // the real environment, which a test cannot rely on, so check the named part.
        let env = clean_env(
            &parent,
            &[("MASON_TASK".into(), "7".into())],
            &["env:FOO".into(), "cargo".into()],
        );
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert!(get("PATH").is_some_and(|p| p.contains("/usr/bin")));
        assert_eq!(get("HOME"), Some("/Users/o"));
        assert_eq!(get("FOO"), Some("bar"));
        assert_eq!(get("MASON_TASK"), Some("7"));
        for gone in ["SSH_AUTH_SOCK", "GH_TOKEN", "AWS_SECRET_ACCESS_KEY", "BAZ"] {
            assert_eq!(get(gone), None, "{gone}");
        }
    }

    #[test]
    fn the_profile_path_is_passed_only_under_the_coverage_job() {
        let profile = |covmap: Option<&str>| {
            let parent = |k: &str| match k {
                "MASON_COVMAP" => covmap.map(String::from),
                "LLVM_PROFILE_FILE" => Some("/work/t1/p-%p-%m.profraw".to_string()),
                _ => None,
            };
            clean_env(&parent, &[], &[])
                .into_iter()
                .find(|(n, _)| n == "LLVM_PROFILE_FILE")
                .map(|(_, v)| v)
        };
        assert_eq!(
            profile(Some("1")).as_deref(),
            Some("/work/t1/p-%p-%m.profraw")
        );
        assert_eq!(profile(None), None);
        assert_eq!(profile(Some("")), None);
    }

    #[test]
    fn a_secret_looking_name_is_not_copied_by_prefix() {
        assert!(looks_secret("CARGO_REGISTRY_TOKEN"));
        assert!(looks_secret("MASON_OWNER_SECRET"));
        assert!(!looks_secret("CARGO_TARGET_DIR"));
        assert!(!looks_secret("MASON_TEST_WORLDS"));
    }
}
