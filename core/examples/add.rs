//! Adds songs to the iPhone at 10.7.0.1, which on a computer is the stand-in that
//! `tests/fake_iphone.py` plays: `cargo run --example add -- PAIRING_FILE SONG…`
use loadin_core::add::{Item, Job, Places, Wire};
use loadin_core::link::{ADDRESS, Way};
use loadin_core::{tags, trouble};
use std::path::PathBuf;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let mut arguments = std::env::args().skip(1);
    let pairing = std::fs::read(arguments.next().expect("a pairing file")).expect("a pairing file that can be read");
    let work = std::env::temp_dir().join("load-in-example");
    let items: Vec<Item> = arguments
        .map(|file| {
            let audio = PathBuf::from(&file);
            let found = tags::inspect(&audio, &audio.file_name().unwrap().to_string_lossy()).expect(&file);
            Item { song: found.song, audio, cover: None }
        })
        .collect();
    let way = Way { address: ADDRESS.into(), ports: vec![], pairing };
    let places = Places { backups: work.join("backups"), work };
    let job = Job::new(Wire::new(way), places, Arc::default(), Arc::new(|step| println!("{step:?}")));
    let result = job.add(&items, true).await;
    println!("{}\n{result:?}", trouble::recent());
    std::process::exit(result.map_or(1, |outcome| i32::from(outcome.added != items.len() || !outcome.restarting)));
}
