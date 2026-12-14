// SPDX-License-Identifier: GPL-3.0-or-later

//! Hash the sources a world snapshot depends on, so a build that changes how events
//! reduce, what a `World` holds, or how a snapshot is written never reads a snapshot
//! another build wrote. The hash is `MASON_REDUCER_HASH` (see `snapshot::reducer_hash`).

use std::path::Path;

fn fnv(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h ^= u64::from(*b);
        *h = h.wrapping_mul(0x0100_0000_01b3);
    }
}

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn main() {
    let root = std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir");
    let root = Path::new(&root);
    let mut files = vec![];
    // The engine (reducer, world) and the core types it folds events into, and the
    // snapshot codec itself.
    sources(&root.join("../engine/src"), &mut files);
    sources(&root.join("../core/src"), &mut files);
    files.push(root.join("src/snapshot.rs"));
    files.sort();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for f in &files {
        // Relative names, so the hash does not depend on where the tree is.
        let rel = f.strip_prefix(root).unwrap_or(f);
        fnv(&mut h, rel.to_string_lossy().replace("\\", "/").as_bytes());
        fnv(&mut h, &std::fs::read(f).unwrap_or_default());
    }
    println!("cargo:rustc-env=MASON_REDUCER_HASH={h:016x}");
    println!("cargo:rerun-if-changed=../engine/src");
    println!("cargo:rerun-if-changed=../core/src");
    println!("cargo:rerun-if-changed=src/snapshot.rs");
    println!("cargo:rerun-if-changed=build.rs");
}
