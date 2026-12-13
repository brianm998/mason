// SPDX-License-Identifier: GPL-3.0-or-later

//! Secrets taken out of a file kept on disk (task 2415): a step's `{name}.log`, a CI job log, a
//! closed host's `journal`. The text is cleaned by `mason_core::redact::secrets`, the one
//! redactor. The file is rewritten (next to itself, then renamed over it) only when something
//! went, so a binary file with no secret is never changed.

use std::io;
use std::path::Path;

/// Redact `path` in place. Returns how many secrets went; a missing file is none.
pub fn file(path: &Path) -> io::Result<usize> {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&data);
    let (clean, n) = mason_core::redact::secrets(&text);
    if n == 0 {
        return Ok(0);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".redacting");
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, clean)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(n)
}

/// As [`file`], for a place where a failure only means the file stays as it was: it is noted.
pub fn file_or_note(path: &Path) {
    if let Err(e) = file(path) {
        eprintln!("redaction: cannot clean {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_goes_and_a_clean_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.log");
        let secret = ["gh", "p_", &"a1".repeat(20)].concat();
        std::fs::write(&p, format!("one\ntoken {secret}\n")).unwrap();
        assert_eq!(file(&p).unwrap(), 1);
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(t.contains("[secret]") && !t.contains(&secret), "{t}");
        let q = dir.path().join("bin");
        std::fs::write(&q, [0xff, 0xfe, 0, 1]).unwrap();
        assert_eq!(file(&q).unwrap(), 0);
        assert_eq!(std::fs::read(&q).unwrap(), vec![0xff, 0xfe, 0, 1]);
        assert_eq!(file(&dir.path().join("none")).unwrap(), 0);
    }
}
