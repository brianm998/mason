// SPDX-License-Identifier: GPL-3.0-or-later

//! Writes the events of a fake build into a store, for scripts/exit/s1657.sh. The daemon must
//! not be running: this opens the database itself.
//!
//!   release_fake DB

use mason_store::Store;

#[path = "../tests/fixtures/releases.rs"]
mod fixture;

fn main() {
    let db = std::env::args().nth(1).expect("usage: release_fake DB");
    let store = Store::open(&db).expect("open the store");
    store.append(fixture::register()).expect("register");
    for build in 1..=2 {
        for e in fixture::fake_build("app", build, 100 * build) {
            store.append(e).expect("append");
        }
    }
    store.verify().expect("verify");
}
