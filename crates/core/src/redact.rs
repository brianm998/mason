// SPDX-License-Identifier: GPL-3.0-or-later

//! The one secret redactor (task 2415). Pure text in, text out: every place that stores or
//! serves text calls [`secrets`] (journals, logs, owner messages, proposals, progress lines),
//! and the other redactors call it for their secret half.
//!
//! What goes, each replaced by [`MARKER`]:
//! - PEM private key blocks, from the `BEGIN` line to the `END` line, across lines;
//! - credentials in a URL (`scheme://user:pass@host`, `scheme://token@host`);
//! - the value of `name=value`, `name: value` and `"name": "value"` where the name contains
//!   key, token, secret, password, passwd or authorization, and what follows `Bearer`;
//! - words with the prefix of a well-known credential (`github_pat_`, `glpat-`, `xoxb-`,
//!   `AKIA`, `AIza`, `ya29.`, `eyJ` for a JWT, `sk-`, ...);
//! - opaque runs: base64 (with `+`, `/`, `=`), base64url, and 32+ letters and digits in a row.
//!
//! Over-redaction is accepted (a 32-digit hex run goes). A git object name of 40 or 64 hex
//! digits stays, since feedback names commits by it. A leak is not accepted.

/// What a redacted secret becomes.
pub const MARKER: &str = "[secret]";

/// Prefixes of well-known credential formats, matched at the start of a word (12+ characters).
const PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "xoxr-",
    "AIza",
    "eyJ",
    "ya29.",
];

/// Prefixes that are also ordinary words now and then: they count with a digit in the word.
const GENERIC_PREFIXES: &[&str] = &["sk-", "sk_", "pk-", "rk_", "key-"];

/// Names whose value is a secret.
const NAMES: &[&str] = &[
    "key",
    "token",
    "secret",
    "password",
    "passwd",
    "authorization",
];

/// `text` with every secret taken out, and how many were.
pub fn secrets(text: &str) -> (String, usize) {
    let (t, a) = pem(text);
    let (t, b) = url_credentials(&t);
    let (t, c) = assignments(&t);
    let (t, d) = words(&t);
    (t, a + b + c + d)
}

// ---- PEM blocks ----------------------------------------------------------------------------

const BEGIN: &str = "-----BEGIN ";
const END: &str = "-----END ";
const DASHES: &str = "-----";

fn pem(text: &str) -> (String, usize) {
    if !text.contains(BEGIN) {
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut n = 0;
    while let Some(i) = rest.find(BEGIN) {
        let after = &rest[i + BEGIN.len()..];
        let Some(h) = after.find(DASHES) else {
            break;
        };
        if !after[..h].contains("PRIVATE KEY") {
            out.push_str(&rest[..i + BEGIN.len()]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..i]);
        let body = &after[h + DASHES.len()..];
        // No footer: the block runs to the end of the text.
        let end = body.find(END).map_or(body.len(), |e| {
            let a = e + END.len();
            body[a..]
                .find(DASHES)
                .map_or(body.len(), |f| a + f + DASHES.len())
        });
        out.push_str(MARKER);
        n += 1;
        rest = &body[end..];
    }
    out.push_str(rest);
    (out, n)
}

// ---- URL credentials -----------------------------------------------------------------------

fn url_credentials(text: &str) -> (String, usize) {
    if !text.contains("://") {
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut n = 0;
    while let Some(i) = rest.find("://") {
        let start = i + 3;
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| c.is_whitespace() || "/?#\"'\\<>)]".contains(c))
            .unwrap_or(tail.len());
        let auth = &tail[..end];
        match auth.rfind('@') {
            // `ssh://git@host` carries no secret.
            Some(at) if at > 0 && &auth[..at] != "git" && &auth[..at] != MARKER => {
                out.push_str(MARKER);
                out.push_str(&auth[at..]);
                n += 1;
            }
            _ => out.push_str(auth),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    (out, n)
}

// ---- name = value, Bearer ------------------------------------------------------------------

fn is_name(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')
}

fn is_stop(c: u8) -> bool {
    c.is_ascii_whitespace() || matches!(c, b'"' | b'\'' | b'\\' | b',' | b';' | b'}' | b']' | b'`')
}

fn sensitive(name: &str) -> bool {
    if name.len() > 80 {
        return false;
    }
    let l = name.to_ascii_lowercase();
    // `max_tokens`, `input_tokens`: counts, not credentials.
    !l.ends_with("tokens") && NAMES.iter().any(|n| l.contains(n))
}

fn skip_inline(b: &[u8], j: &mut usize) {
    while *j < b.len() && matches!(b[*j], b' ' | b'\t') {
        *j += 1;
    }
}

fn value_end(b: &[u8], from: usize) -> usize {
    let mut e = from;
    while e < b.len() && !is_stop(b[e]) {
        e += 1;
    }
    e
}

/// Where the value of the name that ends at `i` starts and ends, if it has a secret one.
fn value_after(text: &str, i: usize, name: &str) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let lname = name.to_ascii_lowercase();
    let mut j = i;
    // The closing quote of the name (`"token":`, or `\"token\":` inside JSON).
    while j < b.len() && j - i < 2 && matches!(b[j], b'"' | b'\'' | b'\\') {
        j += 1;
    }
    let quoted_name = j > i;
    skip_inline(b, &mut j);
    if j < b.len() && matches!(b[j], b'=' | b':') {
        j += 1;
        if j < b.len() && matches!(b[j], b'=' | b'>') {
            j += 1;
        }
        if j < b.len() && b[j] == b':' {
            return None; // `Token::new`
        }
        skip_inline(b, &mut j);
    } else if name.starts_with("--") && !quoted_name && j > i && j < b.len() && b[j] != b'-' {
        // `--token abc`
    } else {
        return None;
    }
    let mut quoted = false;
    let q = j;
    while j < b.len() && j - q < 2 && matches!(b[j], b'"' | b'\'' | b'\\') {
        j += 1;
        quoted = true;
    }
    let vs = j;
    let mut ve = value_end(b, vs);
    if ve == vs {
        return None;
    }
    let v = &text[vs..ve];
    if v.starts_with(MARKER) || v.starts_with("[secret") || v.starts_with(['$', '<']) {
        return None;
    }
    let lv = v.to_ascii_lowercase();
    if v.bytes().all(|c| c.is_ascii_digit())
        || matches!(lv.as_str(), "true" | "false" | "null" | "none" | "nil")
    {
        return None;
    }
    if lname.contains("authorization") && matches!(lv.as_str(), "bearer" | "basic" | "token") {
        let mut k = ve;
        skip_inline(b, &mut k);
        let e2 = value_end(b, k);
        if e2 > k {
            ve = e2;
        }
    }
    let v = &text[vs..ve];
    // Source code (`self.token = make(x)`) is not a value; a short value is only taken from
    // an environment-style name or a quoted one.
    let env_style = !name.bytes().any(|c| c.is_ascii_lowercase());
    if v.contains('(') || v.contains("::") || (v.len() < 8 && !env_style && !quoted) {
        return None;
    }
    Some((vs, ve))
}

fn assignments(text: &str) -> (String, usize) {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut last, mut n) = (0, 0, 0);
    while i < b.len() {
        if !is_name(b[i]) {
            i += 1;
            continue;
        }
        let s = i;
        while i < b.len() && is_name(b[i]) {
            i += 1;
        }
        let name = &text[s..i];
        let found = if name.eq_ignore_ascii_case("bearer") {
            let mut k = i;
            skip_inline(b, &mut k);
            let e = value_end(b, k);
            let v = &text[k..e];
            (k > i && e - k >= 8 && !v.starts_with(MARKER)).then_some((k, e))
        } else if sensitive(name) {
            value_after(text, i, name)
        } else {
            None
        };
        if let Some((vs, ve)) = found {
            out.push_str(&text[last..vs]);
            out.push_str(MARKER);
            last = ve;
            n += 1;
            i = ve;
        }
    }
    out.push_str(&text[last..]);
    (out, n)
}

// ---- words ---------------------------------------------------------------------------------

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'+' | b'/')
}

fn base64ish(chunk: &str) -> bool {
    let b = chunk.as_bytes();
    let all = b
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='));
    if !all || b.len() < 32 || matches!(b[0], b'/' | b'.' | b'~') {
        return false;
    }
    let (mut up, mut low, mut dig, mut sym, mut slash) = (false, false, false, false, false);
    for &c in b {
        up |= c.is_ascii_uppercase();
        low |= c.is_ascii_lowercase();
        dig |= c.is_ascii_digit();
        sym |= matches!(c, b'+' | b'=');
        slash |= c == b'/';
    }
    up && low && dig && (sym || (slash && b.len() >= 40))
}

fn is_key(core: &str) -> bool {
    let l = core.len();
    if l >= 12 && PREFIXES.iter().any(|p| core.starts_with(p)) {
        return true;
    }
    if l >= 12
        && GENERIC_PREFIXES.iter().any(|p| core.starts_with(p))
        && core.bytes().any(|c| c.is_ascii_digit())
    {
        return true;
    }
    if l >= 16
        && (core.starts_with("AKIA") || core.starts_with("ASIA"))
        && core
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return true;
    }
    // A git object name (40 hex digits, or 64 for SHA-256) is how a revert, a batch or a
    // failing commit is named in feedback: it stays.
    if matches!(core.len(), 40 | 64) && core.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    {
        return false;
    }
    // One unbroken run of letters and digits (a UUID or a dotted version never has one).
    if core.split(['-', '.']).any(|p| {
        p.len() >= 32
            && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+')
            && p.bytes().any(|c| c.is_ascii_digit())
            && p.bytes().any(|c| c.is_ascii_alphabetic())
    }) {
        return true;
    }
    // Base64url.
    l >= 32
        && core
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        && core.bytes().any(|c| c.is_ascii_uppercase())
        && core.bytes().any(|c| c.is_ascii_lowercase())
        && core.bytes().any(|c| c.is_ascii_digit())
}

fn chunk(chunk: &str) -> Option<String> {
    if base64ish(chunk) {
        return Some(MARKER.to_string());
    }
    let mut hit = false;
    let parts: Vec<String> = chunk
        .split('/')
        .map(|s| {
            let t = s.trim_start_matches(['.', '-']);
            let lead = s.len() - t.len();
            let core = t.trim_end_matches(['.', '-', '=']);
            if is_key(core) {
                hit = true;
                format!("{}{MARKER}{}", &s[..lead], &t[core.len()..])
            } else {
                s.to_string()
            }
        })
        .collect();
    hit.then(|| parts.join("/"))
}

fn words(text: &str) -> (String, usize) {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut last, mut n) = (0, 0, 0);
    while i < b.len() {
        if !is_word(b[i]) {
            i += 1;
            continue;
        }
        let s = i;
        while i < b.len() && is_word(b[i]) {
            i += 1;
        }
        while i < b.len() && b[i] == b'=' {
            i += 1;
        }
        if i - s < 12 {
            continue;
        }
        // In JSON an escaped newline glues its letter to the next word: `\nghp_...`.
        let escaped = s > 0 && b[s - 1] == b'\\' && matches!(b[s], b'n' | b'r' | b't');
        let found = chunk(&text[s..i]).map(|r| (s, r)).or_else(|| {
            escaped
                .then(|| chunk(&text[s + 1..i]).map(|r| (s + 1, r)))
                .flatten()
        });
        if let Some((at, rep)) = found {
            out.push_str(&text[last..at]);
            out.push_str(&rep);
            last = i;
            n += 1;
        }
    }
    out.push_str(&text[last..]);
    (out, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every secret below is built from pieces, so no source line is itself shaped like one.
    fn gone(secret: &str) {
        let text = format!("before {secret} after\nnext line");
        let (out, n) = secrets(&text);
        assert!(n >= 1, "{text}");
        assert!(!out.contains(secret), "{out}");
        assert!(out.contains(MARKER), "{out}");
        assert!(
            out.starts_with("before ") && out.ends_with("after\nnext line"),
            "{out}"
        );
    }

    #[test]
    fn a_jwt_goes() {
        gone(
            &[
                "ey",
                "JhbGciOiJIUzI1NiJ9.",
                "eyJzdWIiOiIxIn0.",
                "c2lnbmF0dXJl",
            ]
            .concat(),
        );
    }

    #[test]
    fn base64_with_plus_slash_and_equals_goes() {
        gone(&["Zm9vYmFy", "+YmF6/cXV4QWJD", "RUZHMTIz", "NDU2Nzg5MA=="].concat());
    }

    #[test]
    fn url_credentials_go_and_the_rest_of_the_url_stays() {
        let (a, _) =
            secrets(&["see https://", "me:pw-123", "@example.invalid/repo.git now"].concat());
        assert_eq!(a, "see https://[secret]@example.invalid/repo.git now");
        let (b, _) = secrets(&["git clone https://", "tok123abc", "@example.invalid/x"].concat());
        assert_eq!(b, "git clone https://[secret]@example.invalid/x");
        let (c, n) = secrets("ssh://git@github.com/org/repo.git");
        assert_eq!((c.as_str(), n), ("ssh://git@github.com/org/repo.git", 0));
    }

    #[test]
    fn a_pem_block_goes_across_lines_and_inside_json() {
        let head = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let foot = ["-----END ", "PRIVATE KEY-----"].concat();
        let text = format!("one\n{head}\nMIIEvQIBADAN\nabcdefgh\n{foot}\ntwo");
        let (out, n) = secrets(&text);
        assert_eq!((out.as_str(), n), ("one\n[secret]\ntwo", 1));
        let json = format!(r#"{{"text":"a {head}\nMIIEvQ\n{foot}\nb"}}"#);
        let (out, _) = secrets(&json);
        assert_eq!(out, r#"{"text":"a [secret]\nb"}"#);
        // A public certificate is not a secret.
        let cert = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----";
        assert_eq!(secrets(cert).1, 0);
    }

    #[test]
    fn prefixed_keys_go_short_or_dotted() {
        gone(&["github", "_pat_", "11ABCDEFG0abcdef"].concat());
        gone(&["gl", "pat-", "abcDEF12345"].concat());
        gone(&["xo", "xb-", "1234-5678-abcd"].concat());
        gone(&["AK", "IA", "ABCDEFGHIJKLMNOP"].concat());
        gone(&["AI", "za", "SyA-abcdefghij"].concat());
        gone(&["ya", "29.", "a0Af.H6Sx-abc"].concat());
        gone(&["sk", "-ant-api03-", "abcDEF123"].concat());
    }

    #[test]
    fn headers_and_assignments_keep_their_names() {
        let (a, _) = secrets("curl -H 'Authorization: Bearer abc.def' x");
        assert_eq!(a, "curl -H 'Authorization: [secret]' x");
        let (b, _) = secrets("Bearer abcdefghij tail");
        assert_eq!(b, "Bearer [secret] tail");
        let (c, _) = secrets("export API_KEY=x\nY=1");
        assert_eq!(c, "export API_KEY=[secret]\nY=1");
        let (d, _) = secrets(r#"{"token": "hunter22", "n": 1}"#);
        assert_eq!(d, r#"{"token": "[secret]", "n": 1}"#);
        let (e, _) = secrets("password: hunter2hunter2");
        assert_eq!(e, "password: [secret]");
        let (f, _) = secrets("--token abcdefghij run");
        assert_eq!(f, "--token [secret] run");
    }

    #[test]
    fn ordinary_text_stays() {
        let text = "Reading crates/daemon/src/views.rs for a long_snake_case_test_name_that_goes_on_and_on\n\
             session 5f0d6b2e-1c3a-4d7e-9a11-0b2c3d4e5f60 version 1.2.3-rc.1 claude-sonnet-4-5-20250929\n\
             /Volumes/sp/mason/mason/w/mason/2415/crates/core/src/redact.rs \
             \"input_tokens\": 1234 max_tokens=4096 the key point: it works Token::new(x) \
             https://github.com/org/repo/pull/12 ssh://git@github.com/x/y.git";
        let (out, n) = secrets(text);
        assert_eq!((out.as_str(), n), (text, 0));
    }

    #[test]
    fn a_prefixed_key_after_a_json_newline_goes() {
        let jwt = ["ey", "JhbGciOiJIUzI1NiJ9.", "eyJzdWIiOiIxIn0.", "c2ln"].concat();
        let (out, _) = secrets(&format!(r#"{{"text":"a\n{jwt}\nb"}}"#));
        assert_eq!(out, r#"{"text":"a\n[secret]\nb"}"#);
    }

    #[test]
    fn a_git_object_name_stays_and_other_hex_runs_go() {
        let sha = "0123456789abcdef".repeat(2) + "01234567";
        assert_eq!(
            secrets(&format!("revert {sha}")),
            (format!("revert {sha}"), 0)
        );
        // Documented over-redaction: any other long run looks like a key.
        let (out, _) = secrets(&"0123456789abcdef".repeat(2));
        assert_eq!(out, MARKER);
    }

    #[test]
    fn no_secret_means_the_same_text() {
        assert_eq!(secrets(""), (String::new(), 0));
        assert_eq!(secrets("héllo wörld ✓"), ("héllo wörld ✓".to_string(), 0));
    }
}
