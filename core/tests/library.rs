mod common;

use common::{Options, Shape, make_library, song};
use loadin_core::collate::{reference_grouping_key, reference_key};
use loadin_core::library::{self, Plan, Song};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Phone {
    dir: TempDir,
    library: PathBuf,
}

impl Phone {
    fn new(options: Options) -> Self {
        let dir = TempDir::new().unwrap();
        let library = dir.path().join("MediaLibrary.sqlitedb");
        make_library(&library, &options);
        Self { dir, library }
    }

    fn add(&self, songs: &[Song]) -> (Plan, Connection, Vec<String>) {
        let plan = library::plan(&self.library, songs).unwrap();
        let merge = library::merge(&self.library, &plan, self.dir.path()).unwrap();
        assert!(!Path::new(&format!("{}-wal", merge.database.display())).exists());
        (plan, Connection::open(&merge.database).unwrap(), merge.notes)
    }
}

fn number(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap_or_else(|e| panic!("{sql}: {e}"))
}
fn text(db: &Connection, sql: &str) -> String {
    db.query_row(sql, [], |r| r.get(0)).unwrap_or_else(|e| panic!("{sql}: {e}"))
}

#[test]
fn a_new_song_looks_like_one_ios_synced() {
    for shape in [Shape::Migrated, Shape::BuiltNew] {
        let phone = Phone::new(Options { shape, ..Options::default() });
        let mut mine = song("late night demo", "Vindle", "late night demo - Single");
        mine.cover = Some(0);
        mine.lyrics = "la la".into();
        let (plan, db, notes) = phone.add(&[mine]);
        assert!(notes[0].starts_with("sort keys: reproduced") && notes.len() == 1, "{notes:?}");

        let pid = number(&db, "SELECT item_pid FROM item_extra WHERE title = 'late night demo'");
        let row = |table: &str, columns: &str| {
            db.query_row(&format!("SELECT {columns} FROM {table} WHERE item_pid = ?1"), [pid], |r| {
                (0..columns.split(',').count())
                    .map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| format!("{v:?}")))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap()
            .join(" ")
        };
        // Synced, in the library, with a file of its own, and nothing about the cloud.
        assert_eq!(
            row("item", "media_type, in_my_library, remote_location_id, disc_number, track_number, composer_pid, composer_order_section, keep_local"),
            "Integer(8) Integer(1) Integer(0) Integer(1) Integer(1) Integer(0) Integer(27) Integer(1)"
        );
        assert_eq!(
            row("item_store", "sync_id != 0, sync_in_my_library, store_saga_id, store_item_id, cloud_status, cloud_in_my_library, is_subscription, subscription_store_item_id"),
            "Integer(1) Integer(1) Integer(0) Integer(0) Integer(0) Integer(0) Integer(0) Integer(0)"
        );
        assert_eq!(
            row("item_state", "is_placeholder, is_valid_content_type, is_library_added, has_non_purgeable_asset, media_type, title, is_protected, is_library_add_eligible"),
            "Integer(0) Integer(1) Integer(1) Integer(1) Integer(8) Text(\"late night demo\") Integer(0) Integer(0)"
        );
        // iOS leaves two of its columns empty, and no others.
        let empty: Vec<String> = db
            .prepare("SELECT name FROM pragma_table_info('item_state') WHERE type = 'INTEGER'")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .flatten()
            .filter(|c| number(&db, &format!("SELECT {c} IS NULL FROM item_state WHERE item_pid = {pid}")) == 1)
            .collect();
        if shape == Shape::BuiltNew {
            assert_eq!(empty, ["contained_persistent_id", "lyrics_adam_id"]);
        }
        assert_eq!(
            row("item_playback", "audio_format, bit_rate, sample_rate, duration, codec_type"),
            "Integer(301) Integer(320) Real(44100.0) Integer(8158500) Integer(0)"
        );
        assert_eq!(row("lyrics", "lyrics, checksum = pending_checksum, checksum != 0"), "Text(\"la la\") Integer(1) Integer(1)");

        // The file is where the row says.
        let (_, placement) = &plan.songs[0];
        assert_eq!(
            text(&db, &format!("SELECT path || '/' || location FROM item JOIN item_extra USING (item_pid) JOIN base_location USING (base_location_id) WHERE item_pid = {pid}")),
            placement.path()
        );
        let folder: i64 = placement.folder[1..].parse().unwrap();
        assert_eq!(number(&db, &format!("SELECT base_location_id FROM item WHERE item_pid = {pid}")), 3840 + folder);

        // So is the cover, for the song and its album, found by the SHA-1 of its token.
        let token = text(&db, &format!("SELECT available_artwork_token FROM best_artwork_token WHERE entity_type = 0 AND entity_pid = {pid}"));
        assert_eq!(
            token,
            text(&db, &format!("SELECT available_artwork_token FROM best_artwork_token WHERE entity_type = 4 AND artwork_type = 6 AND entity_pid = (SELECT album_pid FROM item WHERE item_pid = {pid})"))
        );
        assert_eq!(number(&db, &format!("SELECT artwork_type FROM artwork WHERE artwork_token = '{token}' AND artwork_source_type = 300")), 6);
        assert_eq!(
            format!("{}/{}", library::ARTWORK_FOLDER, text(&db, &format!("SELECT relative_path FROM artwork WHERE artwork_token = '{token}'"))),
            plan.covers[&0].path()
        );
        assert!(token.parse::<u32>().is_ok());

        // New names have iOS's own keys.
        for name in ["late night demo", "Vindle"] {
            let key: Vec<u8> = db.query_row("SELECT sort_key FROM sort_map WHERE name = ?1", [name], |r| r.get(0)).unwrap();
            assert_eq!(key, reference_key(name));
        }
        let key: Vec<u8> = db.query_row("SELECT grouping_key FROM item_artist WHERE item_artist = 'Vindle'", [], |r| r.get(0)).unwrap();
        assert_eq!(key, reference_grouping_key("Vindle"));

        // A new number, not one a playlist remembers from a song deleted long ago.
        assert_eq!(number(&db, &format!("SELECT COUNT(*) FROM container_item WHERE item_pid = {pid}")), 0);
    }
}

#[test]
fn joins_artists_and_albums_that_are_already_there() {
    let phone = Phone::new(Options::default());
    let mut nights = song("Nights (demo)", "FRANK OCEAN", "blonde");
    nights.cover = Some(3);
    let (_, db, _) = phone.add(&[
        nights,
        song("Halo (live)", "Beyonce", "Homecoming Demos"),
        song("Unreleased", "Weeknd", "After Hours"),
        song("Blonde", "Someone Else", "Blonde"),
    ]);
    // Same artist and album, however it's spelled, and they keep their spelling and cover.
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_artist WHERE item_artist LIKE 'frank ocean'"), 1);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item i JOIN album a USING (album_pid) JOIN album_artist b ON b.album_artist_pid = i.album_artist_pid WHERE a.album = 'Blonde' AND b.album_artist = 'Frank Ocean'"), 4);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM best_artwork_token b JOIN album a ON a.album_pid = b.entity_pid WHERE b.entity_type = 4 AND a.album = 'Blonde' AND b.available_artwork_token != ''"), 0);
    // The song still shows its own.
    assert_eq!(number(&db, "SELECT COUNT(*) FROM best_artwork_token b JOIN item_extra e ON e.item_pid = b.entity_pid WHERE b.entity_type = 0 AND e.title = 'Nights (demo)' AND b.available_artwork_token != ''"), 1);
    assert_eq!(number(&db, "SELECT artwork_type FROM artwork"), 1);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_artist WHERE item_artist LIKE 'beyonc%'"), 1);
    // "Weeknd" isn't "The Weeknd", and another artist's "Blonde" is another album.
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_artist WHERE item_artist LIKE '%weeknd'"), 2);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM album WHERE album = 'After Hours'"), 2);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM album WHERE album = 'Blonde'"), 2);
}

#[test]
fn skips_songs_that_are_already_there() {
    let phone = Phone::new(Options::default());
    let first = song("Demo", "Vindle", "Tapes");
    let (_, db, _) = phone.add(std::slice::from_ref(&first));
    drop(db);
    std::fs::copy(phone.dir.path().join("merged.sqlitedb"), &phone.library).unwrap();
    // Again, spelled differently; twice in one go; and one Apple Music streams, which is fine.
    let songs = [song("DEMO", "vindle", "Tapes"), song("Two", "Vindle", "Tapes"), song("Two", "Vindle", "Tapes"), song("Nights", "Frank Ocean", "Blonde")];
    let plan = library::plan(&phone.library, &songs).unwrap();
    assert_eq!(plan.already_there, [0, 2]);
    assert_eq!(plan.songs.iter().map(|(s, _)| s.title.as_str()).collect::<Vec<_>>(), ["Two", "Nights"]);
}

/// Titles in the order Music would list them.
fn listed(db: &Connection, like: &str) -> Vec<String> {
    db.prepare("SELECT title FROM item JOIN item_extra USING (item_pid) WHERE title LIKE ?1 ORDER BY title_order_section, title_order")
        .unwrap()
        .query_map([like], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect()
}

#[test]
fn a_big_batch_sorts_right_without_moving_anything() {
    let phone = Phone::new(Options::default());
    let mut songs: Vec<Song> = (1..=250).rev().map(|i| song(&format!("Beat {i}"), "Vindle", "Beats")).collect();
    songs.push(song("Beast", "Vindle", "Beats"));
    songs.push(song("The Beach", "Vindle", "Beats"));
    let (_, db, notes) = phone.add(&songs);
    assert_eq!(notes.len(), 1, "{notes:?}");
    let expected: Vec<String> = ["The Beach".to_string(), "Beast".to_string()].into_iter().chain((1..=250).map(|i| format!("Beat {i}"))).collect();
    let listed: Vec<String> = listed(&db, "%Bea%");
    assert_eq!(listed, expected);
    // One artist and one album for all of them.
    assert_eq!(number(&db, "SELECT COUNT(*) FROM album WHERE album = 'Beats'"), 1);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_artist WHERE item_artist = 'Vindle'"), 1);
}

#[test]
fn makes_room_when_the_list_is_full() {
    let phone = Phone::new(Options { room: 1, ..Options::default() });
    let before: Vec<String> = listed(&Connection::open(&phone.library).unwrap(), "%");
    let (_, db, notes) = phone.add(&[song("Bloom 1 (demo)", "Aaa", "Zzz"), song("Aardvark", "Aaa", "Zzz")]);
    assert!(notes.iter().any(|n| n.contains("ran out of room")), "{notes:?}");
    let after: Vec<String> = listed(&db, "%");
    assert_eq!(after.iter().filter(|t| *t != "Bloom 1 (demo)" && *t != "Aardvark").cloned().collect::<Vec<_>>(), before);
    let at = |title: &str| after.iter().position(|t| t == title).unwrap();
    assert!(at("Bloom 1 (demo)") > 0 && after[at("Bloom 1 (demo)") + 1] == "Bloom 2", "{after:?}");
    // Music ignores a leading "a", so "a lot" is filed under L.
    assert!(at("Aardvark") < at("Blinding Lights") && at("Blinding Lights") < at("a lot"));
    // The playlist's place too, which nothing but its number says.
    assert_eq!(text(&db, "SELECT s.name FROM container c JOIN sort_map s USING (name_order)"), "My Mix");
}

#[test]
fn sorts_by_name_when_the_keys_are_a_mystery() {
    let phone = Phone::new(Options { real_keys: false, ..Options::default() });
    let songs: Vec<Song> = ["Blip 10", "Blip 9", "Čapek", "Cab", "Zzyzx", "100 Bars"].iter().map(|t| song(t, "frank ocean", "Loose")).collect();
    let (_, db, notes) = phone.add(&songs);
    assert!(notes[0].contains("can't reproduce"), "{notes:?}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    let all: Vec<String> = listed(&db, "%");
    let at = |title: &str| all.iter().position(|t| t == title).unwrap_or_else(|| panic!("{title}"));
    let order = ["Blinding Lights", "Blip 9", "Blip 10", "Bloom 2", "Cab", "Čapek", "EARFQUAKE", "Zero 6", "Zzyzx", "100 Bars"];
    for pair in order.windows(2) {
        assert!(at(pair[0]) < at(pair[1]), "{pair:?} in {all:?}");
    }
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_artist WHERE item_artist LIKE 'frank ocean'"), 1);
}

#[test]
fn includes_what_was_only_in_the_log() {
    let phone = Phone::new(Options::default());
    // Music is running: its latest change sits in the write-ahead log, which is copied along.
    let music = Connection::open(&phone.library).unwrap();
    music.execute_batch("PRAGMA wal_autocheckpoint = 0; UPDATE item_stats SET play_count_user = 777 WHERE item_pid = (SELECT MIN(item_pid) FROM item);").unwrap();
    let copy = phone.dir.path().join("copy.sqlitedb");
    std::fs::copy(&phone.library, &copy).unwrap();
    std::fs::copy(format!("{}-wal", phone.library.display()), format!("{}-wal", copy.display())).unwrap();
    let plan = library::plan(&copy, &[song("Demo", "Vindle", "Tapes")]).unwrap();
    let merge = library::merge(&copy, &plan, phone.dir.path()).unwrap();
    let db = Connection::open(merge.database).unwrap();
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_stats WHERE play_count_user = 777"), 1);
}

#[test]
fn refuses_a_library_it_doesnt_know() {
    let phone = Phone::new(Options::default());
    let db = Connection::open(&phone.library).unwrap();
    db.execute_batch("DROP TRIGGER item_state_extra_insert_sync; DROP TRIGGER item_state_extra_update_sync; ALTER TABLE item_extra RENAME COLUMN location TO place;").unwrap();
    drop(db);
    let error = library::plan(&phone.library, &[song("Demo", "Vindle", "Tapes")]).unwrap_err().to_string();
    assert!(error.contains("item_extra.location is missing") && error.contains("Nothing was changed"), "{error}");

    let phone = Phone::new(Options::default());
    Connection::open(&phone.library).unwrap().execute_batch("PRAGMA user_version = 2120020").unwrap();
    let error = library::plan(&phone.library, &[song("Demo", "Vindle", "Tapes")]).unwrap_err().to_string();
    assert!(error.contains("before 26"), "{error}");
}

#[test]
fn refuses_if_anything_else_would_change() {
    let phone = Phone::new(Options::default());
    let songs = [song("Demo", "Vindle", "Tapes")];
    let plan = library::plan(&phone.library, &songs).unwrap();
    // As if a future iOS had a trigger that touches other songs.
    Connection::open(&phone.library).unwrap().execute_batch("CREATE TRIGGER surprise AFTER INSERT ON item_video BEGIN UPDATE item_stats SET play_count_user = 0; END;").unwrap();
    let error = library::merge(&phone.library, &plan, phone.dir.path()).err().unwrap().to_string();
    assert!(error.contains("rows of item_stats changed"), "{error}");
}
