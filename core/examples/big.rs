//! How long does adding take with a big library? `cargo run --release --example big`
#[path = "../tests/common/mod.rs"]
mod common;
use common::{Options, make_library, song};
use loadin_core::library;
use std::time::Instant;

fn main() {
    let dir = tempfile::tempdir().unwrap();
    for real_keys in [true, false] {
        let path = dir.path().join(format!("big{real_keys}.sqlitedb"));
        common::BIG.store(20_000, std::sync::atomic::Ordering::Relaxed);
        make_library(&path, &Options { real_keys, ..Options::default() });
        println!("library: {} MB", std::fs::metadata(&path).unwrap().len() / 1_000_000);
        let songs: Vec<_> = (0..300).map(|i| song(&format!("New {i}"), &format!("Someone {}", i % 40), &format!("Record {}", i % 60))).collect();
        let started = Instant::now();
        let plan = library::plan(&path, &songs).unwrap();
        println!("plan: {:?}", started.elapsed());
        let started = Instant::now();
        let merge = library::merge(&path, &plan, dir.path()).unwrap();
        println!("merge: {:?} {:?}", started.elapsed(), merge.notes);
    }
}
