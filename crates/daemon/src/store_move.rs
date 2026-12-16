// SPDX-License-Identifier: GPL-3.0-or-later

//! Keeping `store.db` off a slow disk (#2936). `[store] dir` in `daemon.toml` names the
//! directory the database lives in. When it differs from the data directory and the database is
//! still there, it is moved once at startup, under the daemon lock: checkpoint, copy, verify,
//! then the old files are renamed to `.moved-<date>`. Any failure leaves the original in use.

use std::path::{Path, PathBuf};

/// What a start did about the store's place.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to do: no `dir`, `dir` is the data directory, or the database is already there.
    InPlace,
    /// There was no database anywhere: it will be created at the configured place.
    Fresh,
    /// Moved; the old files were renamed with this suffix.
    Moved(String),
}

/// Fold the write-ahead log into the file and truncate it, so the file alone holds everything.
/// Run only while no other process writes the database (the daemon lock is held).
fn checkpoint(path: &Path) -> rusqlite::Result<()> {
    let conn = rusqlite::Connection::open(path)?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
}

fn side(p: &Path, ext: &str) -> PathBuf {
    PathBuf::from(format!("{}{ext}", p.display()))
}

/// Move the store from `data_dir` to `store_dir` if it is not there yet. `copy` is the file
/// copy (a seam for the failure test). On `Err` nothing was changed that matters: the original
/// is intact and still the one to open.
pub fn ensure_moved(
    data_dir: &Path,
    store_dir: &Path,
    now_ms: u64,
    copy: &dyn Fn(&Path, &Path) -> std::io::Result<u64>,
) -> Result<Outcome, String> {
    let old = data_dir.join("store.db");
    let new = store_dir.join("store.db");
    if old == new {
        return Ok(Outcome::InPlace);
    }
    if new.exists() {
        return Ok(Outcome::InPlace);
    }
    if !old.exists() {
        std::fs::create_dir_all(store_dir)
            .map_err(|e| format!("cannot create {}: {e}", store_dir.display()))?;
        return Ok(Outcome::Fresh);
    }
    std::fs::create_dir_all(store_dir)
        .map_err(|e| format!("cannot create {}: {e}", store_dir.display()))?;
    let want = mason_store::db_last_seq(&old).map_err(|e| format!("cannot read the store: {e}"))?;
    // After this the file holds everything; the -wal is empty.
    checkpoint(&old).map_err(|e| format!("cannot checkpoint the store: {e}"))?;
    let tmp = store_dir.join("store.db.moving");
    let _ = std::fs::remove_file(&tmp);
    let r = (|| -> Result<(), String> {
        copy(&old, &tmp).map_err(|e| format!("cannot copy the store to {}: {e}", tmp.display()))?;
        let got = mason_store::db_last_seq(&tmp).map_err(|e| format!("copy unreadable: {e}"))?;
        if got != want {
            return Err(format!("copy has last_seq {got}, original {want}"));
        }
        std::fs::rename(&tmp, &new).map_err(|e| format!("cannot place {}: {e}", new.display()))
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    let suffix = format!(".moved-{}", crate::autoquarantine::date_of(now_ms));
    for ext in ["", "-wal", "-shm"] {
        let from = side(&old, ext);
        if from.exists() {
            // Best effort: the new copy is already the one in use.
            let _ = std::fs::rename(&from, side(&old, &format!("{ext}{suffix}")));
        }
    }
    Ok(Outcome::Moved(suffix))
}

/// The store directory a new macOS install gets when the data directory is on another volume
/// than the home directory: under Application Support on the system volume. `None` elsewhere,
/// when a store already exists in the data directory, or when both are on one volume.
pub fn default_store_dir(data_dir: &Path, home: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") || data_dir.join("store.db").exists() {
        return None;
    }
    if same_volume(data_dir, home) != Some(false) {
        return None;
    }
    Some(home.join("Library/Application Support/mason-store"))
}

/// Whether two paths are on one volume; `None` if either cannot be told.
pub fn same_volume(a: &Path, b: &Path) -> Option<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let da = std::fs::metadata(a).ok()?.dev();
        let db = std::fs::metadata(b).ok()?.dev();
        Some(da == db)
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        None
    }
}

/// The mount point's name for a path (`/Volumes/sp`, or `/` on the system volume), by `df`.
pub fn volume_of(path: &Path) -> Option<String> {
    let out = std::process::Command::new("df")
        .arg("-P")
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text.lines().nth(1)?;
    // The mount point is the last column; it may contain spaces, so take from the 6th field on.
    let f: Vec<&str> = line.split_whitespace().collect();
    (f.len() >= 6).then(|| f[5..].join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_store::Store;

    fn seeded(dir: &Path) -> u64 {
        std::fs::create_dir_all(dir).unwrap();
        let s = Store::open(dir.join("store.db")).unwrap();
        let n = s.last_seq().unwrap();
        // Keep the handle's WAL around: the move must cope with a live -wal file.
        std::mem::forget(s);
        n
    }

    fn plain(a: &Path, b: &Path) -> std::io::Result<u64> {
        std::fs::copy(a, b)
    }

    #[test]
    fn a_configured_dir_moves_the_store_with_its_wal() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let to = t.path().join("sys");
        let seq = seeded(&data);
        let out = ensure_moved(&data, &to, 0, &plain).unwrap();
        assert_eq!(out, Outcome::Moved(".moved-1970-01-01".into()));
        assert_eq!(mason_store::db_last_seq(to.join("store.db")).unwrap(), seq);
        assert!(!data.join("store.db").exists());
        assert!(data.join("store.db.moved-1970-01-01").exists());
        assert_eq!(
            Store::open(to.join("store.db"))
                .unwrap()
                .last_seq()
                .unwrap(),
            seq
        );
    }

    #[test]
    fn a_second_start_does_not_move_it_again() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let to = t.path().join("sys");
        seeded(&data);
        ensure_moved(&data, &to, 0, &plain).unwrap();
        let before = std::fs::metadata(to.join("store.db"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            ensure_moved(&data, &to, 1, &plain).unwrap(),
            Outcome::InPlace
        );
        let after = std::fs::metadata(to.join("store.db"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after);
        assert!(!data.join("store.db").exists());
    }

    #[test]
    fn a_failed_copy_leaves_the_original_in_use() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let to = t.path().join("sys");
        let seq = seeded(&data);
        let bad = |_: &Path, _: &Path| -> std::io::Result<u64> {
            Err(std::io::Error::other("disk gone"))
        };
        assert!(ensure_moved(&data, &to, 0, &bad).is_err());
        assert_eq!(
            mason_store::db_last_seq(data.join("store.db")).unwrap(),
            seq
        );
        assert!(!to.join("store.db").exists());
        assert!(!to.join("store.db.moving").exists());
        // A copy that is short (wrong content) is refused as well.
        let short = |_: &Path, b: &Path| -> std::io::Result<u64> {
            std::fs::write(b, b"junk")?;
            Ok(4)
        };
        assert!(ensure_moved(&data, &to, 0, &short).is_err());
        assert!(data.join("store.db").exists());
        assert!(!to.join("store.db").exists());
    }

    #[test]
    fn the_store_dir_setting_is_read_from_daemon_toml() {
        use crate::config::parse_store_dir;
        assert_eq!(parse_store_dir("").unwrap(), None);
        assert_eq!(
            parse_store_dir("[store]\ndir = \"/x/y\"\n").unwrap(),
            Some(PathBuf::from("/x/y"))
        );
        assert!(parse_store_dir("[store]\ndir = 3\n").is_err());
    }
}
