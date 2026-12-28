// SPDX-License-Identifier: GPL-3.0-or-later

//! Transient network failures (#1185, decision 1133).
//!
//! A few minutes without DNS must not fail a landing batch, use up a task's test rounds or be
//! blamed on the change. This module says which errors are the network's, retries the git calls
//! that meet one, and keeps the host-wide record the one "network outage" alert is made from.
//! A refused credential is never the network's: waiting does not change it.

use std::sync::Mutex;
use std::time::Duration;

/// Name resolution failed, or there is no way to the host. Only the machine's network (or the
/// far side's) says these.
const UNREACHABLE: [&str; 10] = [
    "could not resolve host",
    "couldn't resolve host",
    "nodename nor servname provided",
    "temporary failure in name resolution",
    "name or service not known",
    "network is unreachable",
    "network is down",
    "no route to host",
    "failed to connect to",
    "couldn't connect to server",
];

/// A connection git or curl lost part way. Worded by git and curl, so a log saying one of them
/// is about a fetch or a push.
const CUT_OFF: [&str; 4] = [
    "rpc failed",
    "early eof",
    "the remote end hung up",
    "empty reply from server",
];

/// Said by git and ssh, and also by many programs and tests about connections of their own:
/// matched in the error of a git call, never in a suite's log.
const GIT_ONLY: [&str; 2] = ["connection reset", "timed out"];

/// Why git or curl could not verify a certificate (#4117): the network answered for another
/// host, or this machine's CA list does not know the issuer. Matched only where [`CERTIFICATE_BY`]
/// begins the report, so a product's own TLS words are not these. A self-signed or expired
/// certificate is not listed: a test's own server has those.
const CERTIFICATE: [&str; 3] = [
    "ssl certificate problem: unable to get local issuer certificate",
    "ssl: no alternative certificate subject name matches target host name",
    "server certificate verification failed",
];

/// How curl begins that report (git's begins with the URL it could not access).
const CERTIFICATE_BY: [&str; 2] = ["curl: (60) ", "curl: (51) "];

/// Lines at the end of a suite's log that are looked at.
const LOG_TAIL: usize = 40;

/// Whether an error is the credential (or the account's rights) being refused.
pub fn refused(e: &str) -> bool {
    mason_landing::promote::refused(e)
}

/// Where git or curl begin to report, in the lower-cased `l`, that a certificate does not verify.
fn certificate_at(l: &str) -> Option<usize> {
    const GIT: &str = "fatal: unable to access '";
    let why = |s: &str| CERTIFICATE.iter().any(|m| s.starts_with(m));
    l.find(GIT)
        .filter(|at| {
            l[at + GIT.len()..]
                .split_once("': ")
                .is_some_and(|(_, s)| why(s))
        })
        .or_else(|| {
            CERTIFICATE_BY
                .iter()
                .find_map(|p| l.find(p).filter(|at| why(&l[at + p.len()..])))
        })
}

/// Is the lower-cased line of a log git's or curl's own certificate report? It must begin the
/// line: an assertion that quotes one does not.
fn certificate_line_of_a_tool(l: &str) -> bool {
    certificate_at(l.trim_start()) == Some(0)
}

/// git's or curl's report of a certificate that does not verify, wherever in `text` it is.
/// Waiting may not cure one (an old CA list stays old), so an alert shows it.
pub fn certificate_failure(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let at = certificate_at(&line.to_ascii_lowercase())?;
        Some(line[at..].trim().chars().take(200).collect())
    })
}

fn server_error(l: &str) -> bool {
    ["500", "502", "503", "504"]
        .iter()
        .any(|c| l.contains(&format!("error: {c}")))
}

/// Whether the error of a git call is the network's: name resolution, no route, a lost or timed
/// out connection, a 5xx, a certificate that does not verify. A rejection the remote decided on is not.
pub fn is_network(e: &str) -> bool {
    if refused(e) {
        return false;
    }
    let l = e.to_ascii_lowercase();
    UNREACHABLE
        .iter()
        .chain(&CUT_OFF)
        .chain(&GIT_ONLY)
        .any(|m| l.contains(m))
        || server_error(&l)
        || certificate_failure(&l).is_some()
}

/// [`is_network`], or the remote rejecting a push for a reason of its own ("remote rejected"):
/// the next try may well work (#772).
pub fn is_transient(e: &str) -> bool {
    !refused(e) && (is_network(e) || e.to_ascii_lowercase().contains("remote rejected"))
}

/// Said by cargo when it cannot fetch the registry index or a crate, on a line of its own near the
/// line that names the cause ("Could not resolve host"). Counted in a script's indented output
/// too (`    | `): that is cargo run by an exit script.
const CARGO_FAILED: [&str; 5] = [
    "unable to update registry",
    "failed to download",
    "download of config.json failed",
    "curl failed",
    "spurious network error",
];

/// Said by git and ssh when a fetch fails. MASON's own tests and exit scripts run git against
/// broken or missing remotes on purpose, so these count only on a line the suite itself printed
/// at the start of the line, never in a script's indented output.
const GIT_FAILED: [&str; 4] = [
    "fatal: unable to access",
    "failed to fetch into",
    "could not read from remote repository",
    "ssh: could not resolve",
];

/// The lines of a suite's log that are not a failing Rust test's captured output: libtest prints
/// each failing test's stdout/stderr between `---- name stdout ----` and the next such header,
/// the `failures:` list or `test result:`. What a test printed is the product talking, even when
/// it says a host could not be resolved.
fn outside_captures(output: &str) -> Vec<&str> {
    let mut in_capture = false;
    let mut kept = vec![];
    for line in output.lines() {
        let t = line.trim();
        if t.starts_with("---- ") && (t.ends_with(" stdout ----") || t.ends_with(" stderr ----")) {
            in_capture = true;
            continue;
        }
        if in_capture && (t == "failures:" || t.starts_with("test result:")) {
            in_capture = false;
        }
        if !in_capture {
            kept.push(line);
        }
    }
    kept
}

/// The line of a suite's log that says it could not reach the network, if one does: one at the
/// end of the log, or one that [`tool_failure`] finds. Narrower than [`is_network`]: "timed out"
/// and "connection reset" are things a test says about the product.
pub fn log_failure(output: &str) -> Option<String> {
    let lines: Vec<&str> = output.lines().collect();
    let tail = &lines[lines.len().saturating_sub(LOG_TAIL)..];
    if tail.iter().any(|l| refused(l)) {
        return None;
    }
    // A certificate report that a failing test printed is the product's.
    let kept = outside_captures(output);
    tail.iter()
        .rev()
        .find_map(|l| {
            cause(l).filter(|_| {
                !certificate_line_of_a_tool(&l.to_ascii_lowercase()) || kept.contains(l)
            })
        })
        .or_else(|| tool_failure(output))
}

fn cause(line: &str) -> Option<String> {
    let l = line.to_ascii_lowercase();
    (UNREACHABLE.iter().chain(&CUT_OFF).any(|m| l.contains(m))
        || server_error(&l)
        || certificate_line_of_a_tool(&l))
    .then(|| line.trim().chars().take(200).collect())
}

/// The cause line of a failure that cargo, git, ssh or SwiftPM themselves report, wherever it is in the
/// log: an exit-scripts run's DNS lines sit far above its last forty `FAIL sNNN (not run: ...)`
/// lines. A test that merely mentions a host never says what the tools say, so this is safe to
/// ask of a run that names failing tests.
pub fn tool_failure(output: &str) -> Option<String> {
    let kept = outside_captures(output);
    // A package repository throttling the build (Gradle/Maven: "Could not GET '<url>'. Received
    // status code 429 from server: Too Many Requests") is a rate limit, never the product's.
    if let Some(l) = kept.iter().find(|l| {
        let l = l.to_ascii_lowercase();
        l.contains("received status code 429")
            || (l.contains("could not get") && l.contains("status code 429"))
    }) {
        if !kept.iter().any(|l| refused(l)) {
            return Some(l.trim().chars().take(200).collect());
        }
    }
    let by_tool = kept.iter().any(|line| {
        let l = line.to_ascii_lowercase();
        CARGO_FAILED.iter().any(|m| l.contains(m))
            || (!line.starts_with(char::is_whitespace) && GIT_FAILED.iter().any(|m| l.contains(m)))
            // SwiftPM prints git's error indented under this line of its own (#4117).
            || l.starts_with("error: failed to clone repository")
    });
    if !by_tool || kept.iter().any(|l| refused(l)) {
        return None;
    }
    kept.iter().rev().find_map(|l| cause(l))
}

/// The indented output (`    | `) an exit-scripts run printed under `FAIL <name>`, or an empty list
/// when `name` has no such block.
pub fn script_block<'a>(output: &'a str, name: &str) -> Vec<&'a str> {
    let mut block = vec![];
    let mut inside = false;
    for line in output.lines() {
        if inside {
            match line.strip_prefix("    | ") {
                Some(rest) => block.push(rest),
                None => break,
            }
        } else if let Some(rest) = line.strip_prefix("FAIL ") {
            inside = rest == name || rest.starts_with(&format!("{name} "));
        }
    }
    block
}

/// The tests of `tests` whose own exit-scripts block says the network was not there (a cause line
/// of [`log_failure`] in the script's output). Such a failure is nobody's red. The run's tail does
/// not show them: they sit far above the last `FAIL sNNN (not run: ...)` lines.
pub fn network_blocked(output: &str, tests: &[String]) -> Vec<String> {
    tests
        .iter()
        .filter(|t| {
            let block = script_block(output, t);
            !block.iter().any(|l| refused(l)) && block.iter().any(|l| cause(l).is_some())
        })
        .cloned()
        .collect()
}

/// Said by an agent CLI that could not reach its API: Node's error codes and the CLI's own
/// wording. Looked for in the end reason of the run, never in what the agent wrote.
const AGENT_UNREACHABLE: [&str; 11] = [
    "can't reach the api server",
    "unable to connect to api",
    "check your internet or dns",
    "enotfound",
    "eai_again",
    "enetunreach",
    "ehostunreach",
    "econnrefused",
    "etimedout",
    "api error: connection error",
    "request timed out",
];

/// Whether an agent run ended because its API could not be reached (name resolution, no route,
/// a connect timeout, a lost connection). A refused credential, a rate limit or an API error
/// about the request is not this: waiting does not change those.
pub fn agent_unreachable(detail: &str) -> bool {
    if refused(detail) {
        return false;
    }
    let l = detail.to_ascii_lowercase();
    if l.contains("api error: 429") || l.contains("rate limit") {
        return false;
    }
    AGENT_UNREACHABLE
        .iter()
        .chain(&UNREACHABLE)
        .any(|m| l.contains(m))
        || l.contains("econnreset")
}

/// Run `op`; while its error is the network's, `failed` is told, and after `sleep` of the next
/// wait of `backoff` it runs again. The first other result, or the error after the last wait.
pub fn retry<T, E: std::fmt::Display>(
    backoff: &[Duration],
    sleep: impl Fn(Duration),
    mut failed: impl FnMut(&str),
    mut op: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    let mut waits = backoff.iter();
    loop {
        match op() {
            Err(e) => {
                let text = e.to_string();
                if !is_network(&text) {
                    return Err(e);
                }
                failed(&text);
                let Some(wait) = waits.next() else {
                    return Err(e);
                };
                tracing::warn!(
                    "the network failed, trying again in {} s: {text}",
                    wait.as_secs()
                );
                sleep(*wait);
            }
            ok => return ok,
        }
    }
}

/// The reason of every failure that is not about the code because the network was not there.
pub const SUITE_REASON: &str = "could not reach the network";

/// The network failures met lately, host-wide: `(when in ms, task or 0)`. In memory: an outage
/// is over long before a restart's reader would care.
#[derive(Default)]
pub struct Outages(Mutex<Vec<(u64, u64)>>);

/// Kept at most this long, whatever the alert's window is.
const KEEP_MS: u64 = 3_600_000;

impl Outages {
    pub fn note(&self, at_ms: u64, task: u64) {
        let mut v = self.0.lock().unwrap_or_else(|e| e.into_inner());
        v.retain(|(t, _)| t.saturating_add(KEEP_MS) >= at_ms);
        v.push((at_ms, task));
    }

    pub fn all(&self) -> Vec<(u64, u64)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "FAIL s1022\n    | error: failed to download from `https://index.crates.io/x`\n    | Could not resolve host: index.crates.io\nFAIL s1023\n    | assertion failed: left == right\nFAIL s1024 (not run: out of time)\n";

    #[test]
    fn a_script_block_naming_dns_is_network_blocked_and_a_real_assertion_is_not() {
        let names: Vec<String> = ["s1022", "s1023", "s1024"].map(String::from).to_vec();
        assert_eq!(network_blocked(RUN, &names), vec!["s1022".to_string()]);
        assert_eq!(
            script_block(RUN, "s1023"),
            vec!["assertion failed: left == right"]
        );
        assert!(script_block(RUN, "s10").is_empty());
    }

    #[test]
    fn name_resolution_and_no_network_errors_and_the_old_ones_are_the_networks() {
        for e in [
            "ssh: Could not resolve hostname github.com: nodename nor servname provided, or not known\nfatal: Could not read from remote repository.",
            "fatal: unable to access 'https://code.videolan.org/x264.git/': Could not resolve host: code.videolan.org",
            "getaddrinfo: nodename nor servname provided, or not known",
            "curl: (6) Temporary failure in name resolution",
            "ssh: connect to host github.com port 22: Network is unreachable",
            "ssh: Could not resolve hostname x: Name or service not known",
            "ssh: connect to host github.com port 22: No route to host",
            "fatal: Connection reset by peer",
            "error: RPC failed; curl 56",
            "fatal: early EOF",
            "fatal: the remote end hung up unexpectedly",
            "git push timed out: no answer within 300s",
            "The requested URL returned error: 503",
            "curl: (52) Empty reply from server",
            "curl: (6) name lookup timed out",
        ] {
            assert!(is_network(e), "{e}");
            assert!(is_transient(e), "{e}");
        }
        assert!(is_transient(" ! [remote rejected] x -> y (failed)"));
        assert!(!is_network(" ! [remote rejected] x -> y (failed)"));
    }

    #[test]
    fn a_maven_central_429_is_a_rate_limit_not_a_product_failure() {
        // The real compose-build lines of the outside-push rerun at 8e918c9438.
        let log = "     > Could not get resource 'https://repo.maven.apache.org/maven2/io/outfoxx/swiftpoet/1.6.5/swiftpoet-1.6.5.pom'.\n\
                   > Could not GET 'https://repo.maven.apache.org/maven2/io/outfoxx/swiftpoet/1.6.5/swiftpoet-1.6.5.pom'. Received status code 429 from server: Too Many Requests\n\
                   > There are 11 more failures with identical causes.\n\nBUILD FAILED in 1m 14s\n";
        assert!(tool_failure(log).unwrap().contains("status code 429"));
        assert!(log_failure(log).is_some());
        // A 429 a test printed in its own captured output is the product talking.
        let own = "---- t::a stdout ----\nReceived status code 429 from server\n\nfailures:\n";
        assert_eq!(tool_failure(own), None);
    }

    #[test]
    fn an_agent_that_cannot_reach_its_api_is_told_from_the_other_ends() {
        for e in [
            "API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)",
            "Unable to connect to API (ECONNREFUSED)",
            "API Error: connect ETIMEDOUT 160.79.104.10:443",
            "getaddrinfo EAI_AGAIN api.anthropic.com",
            "read ECONNRESET",
        ] {
            assert!(agent_unreachable(e), "{e}");
        }
        for e in [
            "API Error: 401 invalid x-api-key",
            "API Error: 403 forbidden",
            "API Error: 429 rate limit reached",
            "API Error: 400 messages: text content blocks must be non-empty",
            "the agent submitted nothing",
        ] {
            assert!(!agent_unreachable(e), "{e}");
        }
    }

    #[test]
    fn a_refused_credential_or_a_rejected_push_is_not() {
        for e in [
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "remote: Invalid username or password\nfatal: Authentication failed",
            " ! [rejected] main -> main (non-fast-forward)\nerror: failed to push some refs",
            "fatal: Could not read from remote repository.",
            "fatal: not a git repository",
            // Refused wins over anything else in the same text.
            "Permission denied (publickey). Connection reset by peer",
            "remote: Invalid username or password\ncurl: (60) SSL certificate problem: unable to get local issuer certificate",
            "certificate verify failed",
        ] {
            assert!(!is_network(e), "{e}");
            assert!(!is_transient(e), "{e}");
        }
    }

    #[test]
    fn a_suite_log_is_read_at_its_end_and_not_for_a_tests_own_timeouts() {
        let log = "cloning x264\nfatal: Could not resolve host: code.videolan.org\nmake: *** [x264] Error 128\n";
        assert_eq!(
            log_failure(log).as_deref(),
            Some("fatal: Could not resolve host: code.videolan.org")
        );
        assert_eq!(
            log_failure("assertion failed: the request timed out\n"),
            None
        );
        assert_eq!(log_failure("Connection reset by peer\n"), None);
        for line in [
            "fatal: unable to access 'https://github.com/groue/Semaphore.git/': SSL: no alternative certificate subject name matches target host name 'github.com'",
            "curl: (60) SSL certificate problem: unable to get local issuer certificate",
        ] {
            assert_eq!(log_failure(&format!("{line}\n")).as_deref(), Some(line));
            assert!(is_network(line), "{line}");
            assert_eq!(certificate_failure(line).as_deref(), Some(line));
            // Inside a failing test's captured output it is the product talking.
            let captured = format!("---- t::a stdout ----\n{line}\n\nfailures:\n    t::a\n");
            assert_eq!(log_failure(&captured), None, "{line}");
            assert_eq!(tool_failure(&captured), None, "{line}");
            // So is an assertion that quotes it.
            let quoted = format!("assertion failed: stderr was \"{line}\"\n  left: \"{line}\"\n");
            assert_eq!(log_failure(&quoted), None, "{line}");
        }
        for own in [
            "certificate verify failed\n",
            "SSL certificate problem: unable to get local issuer certificate\n",
            "assertion failed: the client said certificate verify failed\n",
            "curl: (60) SSL certificate problem: self signed certificate\n",
        ] {
            assert_eq!(log_failure(own), None, "{own}");
        }
        let early = format!("Could not resolve host: x\n{}", "more\n".repeat(LOG_TAIL));
        assert_eq!(log_failure(&early), None);
        assert_eq!(
            log_failure("Could not resolve host: x\nPermission denied (publickey).\n"),
            None
        );
    }

    #[test]
    fn a_package_that_cannot_be_cloned_over_a_bad_certificate_is_the_networks() {
        let log = |why: &str| {
            format!(
                "Fetching https://github.com/groue/Semaphore.git\n\
                 Fetching https://github.com/apple/swift-log.git\n\
                 warning: 'semaphore': skipping cache due to an error\n\
                 error: Failed to clone repository https://github.com/groue/Semaphore.git:\n    \
                 Cloning into bare repository '/tmp/repositories/Semaphore'...\n    \
                 {why}\n\
                 error: Failed to clone repository https://github.com/apple/swift-log.git:\n    \
                 Cloning into bare repository '/tmp/repositories/swift-log'...\n    \
                 {why}\n"
            )
        };
        let bad = "fatal: unable to access 'https://github.com/groue/Semaphore.git/': SSL: no alternative certificate subject name matches target host name 'github.com'";
        assert_eq!(log(bad).lines().count(), 9);
        assert_eq!(tool_failure(&log(bad)).as_deref(), Some(bad));
        assert_eq!(log_failure(&log(bad)).as_deref(), Some(bad));
        // Far above the end of a long log, SwiftPM's own line still finds it.
        let early = format!("{}{}", log(bad), "more\n".repeat(LOG_TAIL));
        assert_eq!(log_failure(&early).as_deref(), Some(bad));
        // A repository that is not there is the change's own red.
        let gone = log("remote: Repository not found.\n    fatal: repository 'https://github.com/groue/Semaphor.git/' not found");
        assert_eq!(tool_failure(&gone), None);
        assert_eq!(log_failure(&gone), None);
    }

    #[test]
    fn a_cargo_registry_failure_is_found_far_above_the_end_of_an_exit_scripts_log() {
        let cargo = "error: failed to get `base64` as a dependency of package `mason-adapter-api v0.1.0`\n\nCaused by:\n  unable to update registry `crates-io`\n\nCaused by:\n  download of config.json failed\n\nCaused by:\n  curl failed\n\nCaused by:\n  [6] Couldn't resolve host name (Could not resolve host: index.crates.io)\n";
        assert!(log_failure(cargo).unwrap().contains("index.crates.io"));
        let mut log = format!("    | {}", cargo.replace('\n', "\n    | "));
        for i in 0..60 {
            log.push_str(&format!("FAIL s{i} (not run: out of time)\n"));
        }
        let line = log_failure(&log).unwrap();
        assert!(line.contains("Could not resolve host"), "{line}");
        // Without a failure the tool reports itself, a mention in the middle is not one.
        let mut mention = String::from("test x: Could not resolve host: example.test\n");
        for i in 0..60 {
            mention.push_str(&format!("FAIL s{i}\n"));
        }
        assert_eq!(log_failure(&mention), None);
        assert_eq!(tool_failure(&mention), None);
        assert!(tool_failure(&log).is_some());
        // A failing test that names a host, at the end of the log, is not the tools' failure.
        assert_eq!(
            tool_failure("not ok 1 - a: Could not resolve host: x\n"),
            None
        );
    }

    #[test]
    fn what_a_failing_test_or_a_script_printed_about_git_is_not_the_network() {
        // A failing Rust test whose captured output has git's and cargo's own words.
        let captured = concat!(
            "running 2 tests\ntest a::b ... FAILED\ntest a::c ... ok\n\nfailures:\n\n",
            "---- a::b stdout ----\n",
            "fatal: unable to access 'https://x.invalid/r.git/': Could not resolve host: x.invalid\n",
            "error: unable to update registry `crates-io`\n  curl failed\n",
            "  Could not resolve host: index.crates.io\n\n",
            "failures:\n    a::b\n\ntest result: FAILED. 1 passed; 1 failed\n",
        );
        assert_eq!(tool_failure(captured), None);
        // An exit script that runs git against a remote that is not there, on purpose.
        let script = concat!(
            "    | fatal: unable to access 'https://x.invalid/r.git/': ",
            "Could not resolve host: x.invalid\n",
            "FAIL s1\nexit-scripts: 0 passed, 1 failed, 0 not run\n",
        );
        assert_eq!(tool_failure(script), None);
        // git's own failure on a line of the suite's own is still the network.
        let own = concat!(
            "fatal: unable to access 'https://github.com/o/r.git/': ",
            "Could not resolve host: github.com\nFAIL s1\n",
        );
        assert!(tool_failure(own).unwrap().contains("github.com"));
        // cargo run by an exit script, indented, still is.
        let script_cargo = concat!(
            "    | error: failed to get `base64` as a dependency\n",
            "    |   unable to update registry `crates-io`\n",
            "    |   curl failed\n",
            "    |   [6] Could not resolve host: index.crates.io\n",
            "FAIL s65\n",
        );
        assert!(tool_failure(script_cargo)
            .unwrap()
            .contains("index.crates.io"));
    }

    #[test]
    fn a_network_error_is_retried_after_each_wait_and_another_error_is_not() {
        let waits = [1, 3, 9].map(Duration::from_secs);
        let slept = std::cell::RefCell::new(vec![]);
        let run = |fails: usize, why: &str| {
            let (mut calls, mut told) = (0, 0);
            let r: Result<(), String> = retry(
                &waits,
                |d| slept.borrow_mut().push(d.as_secs()),
                |_| told += 1,
                || {
                    calls += 1;
                    if calls <= fails {
                        Err(why.to_string())
                    } else {
                        Ok(())
                    }
                },
            );
            (r.is_ok(), calls, told, slept.take())
        };
        let dns = "Could not resolve hostname github.com";
        assert_eq!(run(2, dns), (true, 3, 2, vec![1, 3]));
        assert_eq!(run(9, dns), (false, 4, 4, vec![1, 3, 9]));
        assert_eq!(run(9, "non-fast-forward"), (false, 1, 0, vec![]));
    }
}
