//! Makes a library like an iPhone's, to try things on: `cargo run --example library -- FILE [SONGS]`
//! With `--time` it also adds 300 songs to it, and says how long that takes.
#[path = "../tests/common/mod.rs"]
mod common;

use common::{BIG, Options, make_library, song};
use loadin_core::library;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let time = arguments.iter().any(|a| a == "--time");
    arguments.retain(|a| a != "--time");
    let path = PathBuf::from(arguments.first().expect("where to make it"));
    if let Some(songs) = arguments.get(1) {
        BIG.store(songs.parse().expect("how many songs"), Ordering::Relaxed);
    }
    make_library(&path, &Options::default());
    println!("{}: {} KB", path.display(), std::fs::metadata(&path).unwrap().len() / 1000);
    if time {
        let songs: Vec<_> = (0..300).map(|i| song(&format!("New {i}"), &format!("Someone {}", i % 40), &format!("Record {}", i % 60))).collect();
        let started = Instant::now();
        let plan = library::plan(&path, &songs).unwrap();
        println!("planned in {:?}", started.elapsed());
        let started = Instant::now();
        let merge = library::merge(&path, &plan, path.parent().unwrap()).unwrap();
        println!("added in {:?}: {:?}", started.elapsed(), merge.notes);
    }
}
