// SPDX-License-Identifier: GPL-3.0-or-later

//! Results files a suite names in its output (`<NAME>-RESULTS <absolute path>`), brought back
//! from a node. A parser plugin reads such a file on the coordinator, but the path the suite
//! printed is one on the node. The node copies each named file that lies under the job's slot
//! into the job's results (bounded), the coordinator writes it under the run's own directory,
//! and the path in the output the parser reads is changed to that copy.

use std::path::{Path, PathBuf};

/// Most files a run brings back this way.
pub const MAX_FILES: usize = 8;
/// Largest single file.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// The absolute path a marker line names, if `line` is one: `<WORD>-RESULTS <path>` with
/// `WORD` upper case letters, digits, `_` and `-`.
pub fn marker_path(line: &str) -> Option<&str> {
    let line = line.trim_end();
    let (tag, rest) = line.split_once(' ')?;
    let word = tag.strip_suffix("-RESULTS")?;
    let ok = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    (ok && rest.starts_with('/') && rest.len() > 1).then_some(rest)
}

/// The marker paths of `output`, each once, in order.
pub fn marker_paths(output: &str) -> Vec<&str> {
    let mut out: Vec<&str> = vec![];
    for p in output.lines().filter_map(marker_path) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Only the coordinator picks local names. The node's slot path identifies a payload,
/// never a destination in the checkout.
pub(crate) fn destination(log: &Path, index: usize) -> PathBuf {
    log.with_extension("results").join(index.to_string())
}

/// Copy the files `output` names that are regular files under `slot` (after resolving links)
/// into `dest`, keeping their slot-relative paths. Returns `(path the output printed, path
/// relative to the slot)` for each.
pub fn collect(output: &str, slot: &Path, dest: &Path) -> Vec<(String, String)> {
    let Ok(root) = slot.canonicalize() else {
        return vec![];
    };
    let mut got = vec![];
    for printed in marker_paths(output) {
        if got.len() >= MAX_FILES {
            break;
        }
        let Ok(real) = Path::new(printed).canonicalize() else {
            continue;
        };
        let Ok(rel) = real.strip_prefix(&root) else {
            continue;
        };
        let plain = !rel.as_os_str().is_empty()
            && rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)));
        let Some(rel_s) = rel.to_str().filter(|_| plain) else {
            continue;
        };
        let Ok(m) = std::fs::metadata(&real) else {
            continue;
        };
        if !m.is_file() || m.len() > MAX_BYTES {
            continue;
        }
        let to = dest.join(rel);
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::copy(&real, &to).is_ok() {
            got.push((printed.to_string(), rel_s.to_string()));
        }
    }
    got
}

/// `output` with the path of each marker line that names one of `moved` (`printed`, local
/// path) changed to the local one.
pub fn rewrite(output: &str, moved: &[(String, PathBuf)]) -> String {
    let mut out = String::with_capacity(output.len());
    for line in output.split_inclusive('\n') {
        let body = line.trim_end();
        match marker_path(body).and_then(|p| moved.iter().find(|(from, _)| from == p)) {
            Some((from, local)) => {
                let head = &body[..body.len() - from.len()];
                out.push_str(head);
                out.push_str(&local.to_string_lossy());
                out.push_str(&line[body.len()..]);
            }
            None => out.push_str(line),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_line_names_an_absolute_path() {
        assert_eq!(
            marker_path("HORIZON-CORPUS-RESULTS /a/b c/r.json"),
            Some("/a/b c/r.json")
        );
        assert_eq!(marker_path("X-RESULTS rel/path"), None);
        assert_eq!(marker_path("-RESULTS /a"), None);
        assert_eq!(marker_path("lower-RESULTS /a"), None);
        assert_eq!(marker_path("RESULTS /a"), None);
        assert_eq!(marker_path("note: X-RESULTS /a"), None);
    }

    // Symlinks use std::os::unix, so this test is Unix-only.
    #[cfg(unix)]
    #[test]
    fn files_under_the_slot_are_copied_and_others_are_not() {
        let t = tempfile::tempdir().unwrap();
        let slot = t.path().join("slot");
        std::fs::create_dir_all(slot.join(".build/h")).unwrap();
        std::fs::write(slot.join(".build/h/results.json"), b"{}").unwrap();
        let outside = t.path().join("outside.json");
        std::fs::write(&outside, b"{}").unwrap();
        std::os::unix::fs::symlink(&outside, slot.join("link.json")).unwrap();
        let inside = slot.join(".build/h/results.json");
        let out = format!(
            "x\nA-RESULTS {}\nB-RESULTS {}\nC-RESULTS {}\nD-RESULTS {}/missing\nA-RESULTS {}\n",
            inside.display(),
            outside.display(),
            slot.join("link.json").display(),
            slot.display(),
            inside.display(),
        );
        let dest = t.path().join("dest");
        let got = collect(&out, &slot, &dest);
        assert_eq!(
            got,
            vec![(inside.display().to_string(), ".build/h/results.json".into())]
        );
        assert_eq!(
            std::fs::read(dest.join(".build/h/results.json")).unwrap(),
            b"{}"
        );
        assert!(!dest.join("link.json").exists());
    }

    #[test]
    fn a_file_over_the_limit_is_left() {
        let t = tempfile::tempdir().unwrap();
        let slot = t.path().join("slot");
        std::fs::create_dir_all(&slot).unwrap();
        let big = slot.join("big.json");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_BYTES + 1).unwrap();
        let out = format!("A-RESULTS {}\n", big.display());
        assert!(collect(&out, &slot, &t.path().join("d")).is_empty());
    }

    #[test]
    fn the_path_in_a_marker_line_is_changed_and_nothing_else() {
        let out = "A-RESULTS /node/s/r.json\nplain /node/s/r.json\nA-RESULTS /node/other\n";
        let moved = vec![("/node/s/r.json".to_string(), PathBuf::from("/wt/r.json"))];
        assert_eq!(
            rewrite(out, &moved),
            "A-RESULTS /wt/r.json\nplain /node/s/r.json\nA-RESULTS /node/other\n"
        );
    }
}
