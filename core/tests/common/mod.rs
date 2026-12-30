//! A music library like the one on an iPhone with iOS 27.2 and an Apple Music subscription.
//!
//! `ios27_schema.json` is the exact layout, triggers included, as captured from a phone by rustunes
//! (https://github.com/fbiba/rustunes, MIT, Copyright 2026 Feim Biba). The songs are made up.
#![allow(dead_code)]

pub mod phone;

use loadin_core::collate::{reference_grouping_key, reference_key, section, without_article};
use loadin_core::library::Song;
use rusqlite::{Connection, params};
use serde_json::Value;
use std::path::Path;

/// How iOS came by the library: carried over from an older iOS, or made by iOS 27 itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Migrated,
    BuiltNew,
}

pub fn schema(shape: Shape) -> Vec<(String, String, String)> {
    let rows: Vec<Vec<Value>> = serde_json::from_str(include_str!("../ios27_schema.json")).unwrap();
    let mut rows: Vec<(String, String, String)> = rows
        .into_iter()
        .filter_map(|r| {
            let text = |i: usize| r[i].as_str().map(str::to_string);
            Some((text(0)?, text(1)?, text(3)?))
        })
        .filter(|(_, name, _)| !name.starts_with("sqlite_"))
        .collect();
    // What 27.2 added to 27.0.
    rows.push((
        "index".into(),
        "AlbumCloudChannelName".into(),
        "CREATE INDEX AlbumCloudChannelName ON album (cloud_channel_name ASC)".into(),
    ));
    if shape == Shape::BuiltNew {
        // A library iOS 27 made itself has fewer columns in item_state, without defaults.
        const EXTRA: &str = ", has_redownloadable_catalog_asset ";
        rows.retain(|(kind, name, sql)| {
            !(kind == "index" && name.starts_with("ItemState")
                && ["asset", "supported", "playab", "playable", "has_explicit", "sync_id", "adam_id",
                    "cloud_id", "persistent_id", "is_library_added", "keep_local", "subscription"]
                    .iter().any(|w| sql.to_lowercase().contains(w)))
        });
        for (_, name, sql) in &mut rows {
            if name == "item_state" {
                sql.truncate(sql.find(EXTRA).unwrap());
                *sql = sql.replace(" INTEGER DEFAULT 0", " INTEGER")
                    .replace(", persistent_id INTEGER NOT NULL,", ", persistent_id INTEGER NOT NULL DEFAULT 0,")
                    + ")";
            }
        }
    }
    rows
}

/// How many made-up songs a library gets.
pub static BIG: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(400);

/// The library's own songs: `(title, artist, album)`.
pub fn songs_there() -> Vec<(String, String, String)> {
    let mut songs: Vec<(String, String, String)> = [
        ("Nights", "Frank Ocean", "Blonde"),
        ("Pink + White", "Frank Ocean", "Blonde"),
        ("Self Control", "Frank Ocean", "Blonde"),
        ("Pyramids", "Frank Ocean", "Channel Orange"),
        ("EARFQUAKE", "Tyler, The Creator", "IGOR"),
        ("Blinding Lights", "The Weeknd", "After Hours"),
        ("Halo", "Beyoncé", "I Am... Sasha Fierce"),
        ("a lot", "21 Savage", "i am > i was"),
        ("\"Heroes\"", "David Bowie", "\"Heroes\""),
    ]
    .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
    .to_vec();
    for i in 0..BIG.load(std::sync::atomic::Ordering::Relaxed) {
        songs.push((
            format!("{} {i}", ["Sky", "Echo", "Bloom", "Orbit", "Verse", "June", "Zero"][i % 7]),
            format!("{} Artist {}", ["Lo", "Neon", "Quiet", "Velvet"][i % 4], i % 37),
            format!("Album {}", i % 61),
        ));
    }
    songs
}

pub struct Options {
    pub shape: Shape,
    /// Room between names in the sorted list.
    pub room: i64,
    /// Whether the keys are ones this app can reproduce.
    pub real_keys: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { shape: Shape::Migrated, room: 1 << 30, real_keys: true }
    }
}

pub fn make_library(path: &Path, options: &Options) {
    let db = Connection::open(path).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA user_version = 2410000;").unwrap();
    let schema = schema(options.shape);
    for kind in ["table", "index", "trigger"] {
        for (_, name, sql) in schema.iter().filter(|(k, ..)| k == kind) {
            db.execute_batch(sql).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
    db.execute_batch(
        "BEGIN;
         INSERT INTO _MLDatabaseProperties VALUES ('OrderingLanguage', 'en-US'), ('_UUID', 'TEST');
         INSERT INTO base_location VALUES (0, ''), (200, 'Music/Cache'), (250, 'Music/Downloads');",
    )
    .unwrap();

    let songs = songs_there();
    let genre = "Hip-Hop/Rap";
    let mut names: Vec<String> = vec![genre.to_string(), "My Mix".to_string()];
    for (title, artist, album) in &songs {
        for name in [title, artist, album] {
            names.extend([name.clone(), without_article(name).to_string()]);
        }
    }
    names.sort();
    names.dedup();
    let key = |name: &str| {
        if options.real_keys {
            reference_key(name)
        } else {
            // Something no setting of ICU's gives, in an order that still makes sense.
            let folded = loadin_core::collate::fold(name);
            [&[section(name) as u8, 7][..], folded.as_bytes()].concat()
        }
    };
    names.sort_by_key(|name| key(name));
    for (i, name) in names.iter().enumerate() {
        db.execute(
            "INSERT INTO sort_map VALUES (?1, ?2, ?3, ?4)",
            params![name, (i as i64 + 1) * options.room, section(name), key(name)],
        )
        .unwrap();
    }
    let order = |name: &str| -> (i64, i64) {
        db.query_row("SELECT name_order, name_section FROM sort_map WHERE name = ?1", [name], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let group_key = |name: &str| {
        if options.real_keys { reference_grouping_key(name) } else { [&[9u8][..], name.to_lowercase().as_bytes()].concat() }
    };

    db.execute(
        "INSERT INTO genre (genre_id, genre, grouping_key) VALUES (1, ?1, ?2)",
        params![genre, group_key(genre)],
    )
    .unwrap();
    db.execute(
        "INSERT INTO container (container_pid, name, name_order) VALUES (900, 'My Mix', ?1)",
        [order("My Mix").0],
    )
    .unwrap();
    let find = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Option<i64> { db.query_row(sql, p, |r| r.get(0)).ok() };
    // iOS numbers things randomly on libraries that began on an older version.
    let first = if options.shape == Shape::Migrated { 7_000_000_000_000_000_000 } else { 1 };
    for (i, (title, artist, album)) in songs.iter().enumerate() {
        let item = first + i as i64;
        let ia = find("SELECT item_artist_pid FROM item_artist WHERE item_artist = ?1", &[artist]).unwrap_or_else(|| {
            db.execute(
                "INSERT INTO item_artist (item_artist, sort_item_artist, grouping_key, representative_item_pid) VALUES (?1, ?2, ?3, ?4)",
                params![artist, without_article(artist), group_key(artist), item],
            ).unwrap();
            db.last_insert_rowid()
        });
        let aa = find("SELECT album_artist_pid FROM album_artist WHERE album_artist = ?1", &[artist]).unwrap_or_else(|| {
            let (sort, sec) = order(without_article(artist));
            db.execute(
                "INSERT INTO album_artist (album_artist, sort_album_artist, grouping_key, representative_item_pid, sort_order, sort_order_section, name_order) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![artist, without_article(artist), group_key(artist), item, sort, sec, order(artist).0],
            ).unwrap();
            db.last_insert_rowid()
        });
        let al = find("SELECT album_pid FROM album WHERE album = ?1 AND album_artist_pid = ?2", &[album, &aa]).unwrap_or_else(|| {
            db.execute(
                "INSERT INTO album (album, sort_album, album_artist_pid, grouping_key, representative_item_pid, cloud_library_id) VALUES (?1, ?2, ?3, ?4, ?5, 'l.x')",
                params![album, without_article(album), aa, group_key(album), item],
            ).unwrap();
            let al = db.last_insert_rowid();
            db.execute("INSERT INTO artwork_token (artwork_token, artwork_source_type, artwork_type, entity_pid, entity_type) VALUES (?1, 600, 6, ?2, 4)", params![format!("https://example.com/{al}.jpg"), al]).unwrap();
            db.execute("INSERT INTO best_artwork_token (entity_pid, entity_type, artwork_type, fetchable_artwork_token, fetchable_artwork_source_type) VALUES (?1, 4, 6, ?2, 600)", params![al, format!("https://example.com/{al}.jpg")]).unwrap();
            al
        });
        // Every third one is downloaded.
        let (base, location) = if i % 3 == 0 { (250, format!("{i}.movpkg")) } else { (0, String::new()) };
        let (t, a, l, g) = (order(without_article(title)), order(without_article(artist)), order(without_article(album)), order(genre));
        db.execute(
            "INSERT INTO item (item_pid, media_type, title_order, title_order_section, item_artist_pid, item_artist_order, item_artist_order_section, series_name_order_section, album_pid, album_order, album_order_section, album_artist_pid, album_artist_order, album_artist_order_section, composer_order_section, genre_id, genre_order, genre_order_section, disc_number, track_number, base_location_id, date_added)
             VALUES (?1, 8, ?2, ?3, ?4, ?5, ?6, 27, ?7, ?8, ?9, ?10, ?5, ?6, 27, 1, ?11, ?12, 1, ?13, ?14, ?15)",
            params![item, t.0, t.1, ia, a.0, a.1, al, l.0, l.1, aa, g.0, g.1, i as i64 % 12 + 1, base, 800_000_000 + i as i64],
        ).unwrap();
        db.execute("INSERT INTO item_extra (item_pid, title, sort_title, total_time_ms, media_kind, location) VALUES (?1, ?2, ?3, 200000, 1, ?4)", params![item, title, without_article(title), location]).unwrap();
        db.execute("INSERT INTO item_store (item_pid, store_item_id, store_saga_id, cloud_status, cloud_in_my_library, is_subscription, subscription_store_item_id, cloud_asset_available, cloud_universal_library_id) VALUES (?1, ?2, ?3, 8, 1, 1, ?2, 1, 'i.x')", params![item, 1_440_000_000 + i as i64, 5_000 + i as i64]).unwrap();
        db.execute("INSERT INTO item_stats (item_pid, play_count_user) VALUES (?1, ?2)", params![item, i as i64 % 50]).unwrap();
        db.execute("INSERT INTO item_search (item_pid, search_title, search_album, search_artist, search_album_artist) VALUES (?1, ?2, ?3, ?4, ?4)", params![item, order(title).0, order(album).0, order(artist).0]).unwrap();
        for table in ["item_playback", "item_video", "chapter", "lyrics"] {
            db.execute(&format!("INSERT INTO {table} (item_pid) VALUES (?1)"), [item]).unwrap();
        }
        db.execute("INSERT INTO entity_revision (entity_pid, class) VALUES (?1, 0)", [item]).unwrap();
    }
    // A song deleted long ago that a playlist still remembers.
    db.execute("INSERT INTO container_item (container_pid, item_pid) VALUES (900, ?1)", [first + 5_000]).unwrap();
    db.execute_batch("COMMIT").unwrap();
}

pub fn song(title: &str, artist: &str, album: &str) -> Song {
    Song {
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        genre: "Hip-Hop/Rap".into(),
        year: 2026,
        track: 1,
        duration_ms: 185_000,
        samples: 8_158_500,
        sample_rate: 44_100,
        bit_rate: 320,
        audio_format: 301,
        kind_id: 42,
        file_size: 7_400_000,
        extension: "mp3".into(),
        ..Song::default()
    }
}
