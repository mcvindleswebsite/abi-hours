//! Adds songs to a copy of the phone's music library.
//!
//! The library is a SQLite database. The rows written here are the ones iOS itself writes when a
//! computer syncs a song, as worked out by rustunes (https://github.com/fbiba/rustunes, MIT,
//! docs/04 and docs/05) on iOS 27. In particular the songs are marked as synced, never as part of
//! the iCloud library, so nothing made up is ever sent to Apple Music.
//!
//! Two rules keep the rest of the library safe. Rows that are already there are never changed, only
//! new ones added, and before the result is used [`Merge::check`] proves it by comparing every table
//! with the original. Anything unexpected, such as a layout from a future iOS, is an error, and the
//! phone is left alone.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngExt as _;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension as _, params, params_from_iter};
use sha1::{Digest as _, Sha1};

use crate::collate::{self, Keys, SECTION_NONE};

/// iOS 26. Older libraries store covers differently.
const OLDEST_LAYOUT: i64 = 2_350_000;
/// Newest layout the rows were checked against (iOS 27.3).
const NEWEST_KNOWN_LAYOUT: i64 = 2_420_000;

pub const MUSIC_FOLDER: &str = "iTunes_Control/Music";
pub const ARTWORK_FOLDER: &str = "iTunes_Control/iTunes/Artwork/Originals";
/// `base_location` 3840 is `F00`, 3841 `F01`, and so on. Below 250 iOS treats a file as a cache.
const FIRST_FOLDER_ID: i64 = 3840;
/// Cover art that came with a synced song.
const ARTWORK_SOURCE_SYNC: i64 = 300;
const ENTITY_ITEM: i64 = 0;
const ENTITY_ALBUM: i64 = 4;
const ARTWORK_ITEM: i64 = 1;
const ARTWORK_ALBUM: i64 = 6;
/// Space left between names in `sort_map` when they're spread out again.
const ORDER_STEP: i64 = 1 << 32;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug)]
pub enum Error {
    /// Something to tell the person, in plain words.
    Refused(String),
    Sql(rusqlite::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => f.write_str(why),
            Self::Sql(e) => write!(f, "The music library couldn't be edited ({e})."),
            Self::Io(e) => write!(f, "A file couldn't be read or written ({e})."),
        }
    }
}
impl std::error::Error for Error {}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
fn refuse<T>(why: impl Into<String>) -> Result<T> {
    Err(Error::Refused(why.into()))
}

/// What the library needs to know about a song.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Empty when it's the artist.
    pub album_artist: String,
    pub genre: String,
    pub composer: String,
    pub year: i64,
    pub track: i64,
    pub track_count: i64,
    pub disc: i64,
    pub disc_count: i64,
    pub compilation: bool,
    pub explicit: bool,
    pub copyright: String,
    pub lyrics: String,
    pub duration_ms: i64,
    /// Samples per channel.
    pub samples: i64,
    pub sample_rate: i64,
    /// In kbit/s.
    pub bit_rate: i64,
    /// iOS's number for the codec: 301 MP3, 502 AAC, 601 Apple Lossless…
    pub audio_format: i64,
    /// iOS's number for the kind of file: 42 "MPEG audio file"…
    pub kind_id: i64,
    pub file_size: i64,
    /// `mp3`, `m4a`…
    pub extension: String,
    /// Which cover this song has, if any. Songs with the same picture share a number.
    pub cover: Option<usize>,
}

impl Song {
    fn album_artist_or_artist(&self) -> &str {
        if self.album_artist.is_empty() { &self.artist } else { &self.album_artist }
    }

    /// Everything that needs a place in the sorted list: each name, and what it's filed under.
    fn names(&self) -> impl Iterator<Item = &str> {
        let sorted = [&self.title, &self.artist, &self.album, self.album_artist_or_artist(), &self.composer];
        sorted
            .into_iter()
            .flat_map(|name| [name, collate::without_article(name)])
            .chain([self.genre.as_str()])
    }
}

/// Where a song's file goes on the phone.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// `F07`
    pub folder: String,
    /// `QZXA.mp3`
    pub file_name: String,
}

impl Placement {
    pub fn path(&self) -> String {
        format!("{MUSIC_FOLDER}/{}/{}", self.folder, self.file_name)
    }
}

/// A cover's name in the library, and where its picture goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Cover {
    token: String,
}

impl Cover {
    /// iOS finds a picture by the SHA-1 of its token.
    fn relative_path(&self) -> String {
        let hash: String =
            Sha1::digest(self.token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        format!("{}/{}", &hash[..2], &hash[2..])
    }

    pub fn path(&self) -> String {
        format!("{ARTWORK_FOLDER}/{}", self.relative_path())
    }
}

/// What will be added, decided before any file is copied to the phone.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The songs to add, each with its place.
    pub songs: Vec<(Song, Placement)>,
    /// By `Song::cover`.
    pub covers: BTreeMap<usize, Cover>,
    /// Positions (in the list given) of songs that are already in the library.
    pub already_there: Vec<usize>,
}

/// Opens a copied library with its log folded in, so that it's a single file afterwards.
fn open_copy(database: &Path) -> Result<Connection> {
    let db = Connection::open(database)?;
    let ok: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if ok != "ok" {
        return refuse("The copy of your music library came out damaged. Close Music and try again.");
    }
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    db.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(()))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < OLDEST_LAYOUT {
        return refuse(if version == 0 {
            "Your music library is empty. Open Music once, add any song, and try again."
        } else {
            "Your music library is from an iOS before 26, which this app doesn't support."
        });
    }
    Ok(db)
}

/// The columns each table has, so that a column a newer iOS dropped or added doesn't matter unless
/// a song can't do without it.
struct Layout(HashMap<&'static str, HashSet<String>>);

impl Layout {
    /// The tables written to, with the columns a song needs.
    const NEEDED: [(&'static str, &'static str); 19] = [
        ("item", "item_pid media_type title_order title_order_section item_artist_pid item_artist_order item_artist_order_section album_pid album_order album_order_section album_artist_pid album_artist_order album_artist_order_section genre_id disc_number track_number base_location_id in_my_library date_added"),
        ("item_extra", "item_pid title sort_title total_time_ms location file_size media_kind location_kind_id"),
        ("item_playback", "item_pid audio_format bit_rate sample_rate duration"),
        ("item_stats", "item_pid"),
        ("item_store", "item_pid sync_id sync_in_my_library store_saga_id"),
        ("item_search", "item_pid search_title search_album search_artist search_album_artist"),
        ("item_video", "item_pid"),
        ("chapter", "item_pid"),
        ("lyrics", "item_pid lyrics"),
        ("item_artist", "item_artist_pid item_artist sort_item_artist grouping_key representative_item_pid"),
        ("album_artist", "album_artist_pid album_artist sort_album_artist grouping_key representative_item_pid sort_order sort_order_section name_order"),
        ("album", "album_pid album sort_album album_artist_pid grouping_key representative_item_pid"),
        ("genre", "genre_id genre grouping_key representative_item_pid"),
        ("composer", "composer_pid composer sort_composer grouping_key representative_item_pid"),
        ("sort_map", "name name_order name_section sort_key"),
        ("base_location", "base_location_id path"),
        ("artwork", "artwork_token artwork_source_type relative_path artwork_type"),
        ("artwork_token", "artwork_token artwork_source_type artwork_type entity_pid entity_type"),
        ("best_artwork_token", "entity_pid entity_type artwork_type available_artwork_token"),
    ];

    fn read(db: &Connection) -> Result<Self> {
        let mut tables = HashMap::new();
        for (table, needed) in Self::NEEDED {
            let columns: HashSet<String> = db
                .prepare(&format!("PRAGMA table_info({table})"))?
                .query_map([], |row| row.get(1))?
                .collect::<Result<_, _>>()?;
            if let Some(missing) = needed.split(' ').find(|column| !columns.contains(*column)) {
                return refuse(format!(
                    "This iOS keeps its music library in a way this app doesn't know yet ({table}.{missing} is missing). Nothing was changed."
                ));
            }
            tables.insert(table, columns);
        }
        Ok(Self(tables))
    }

    /// Adds a row, leaving out columns this library doesn't have.
    fn insert(&self, db: &Connection, table: &str, row: &[(&str, Value)]) -> Result<()> {
        let columns = &self.0[table];
        let row: Vec<_> = row.iter().filter(|(column, _)| columns.contains(*column)).collect();
        let names: Vec<_> = row.iter().map(|(column, _)| *column).collect();
        let marks = vec!["?"; row.len()].join(", ");
        db.prepare_cached(&format!(
            "INSERT INTO {table} ({}) VALUES ({marks})",
            names.join(", ")
        ))?
        .execute(params_from_iter(row.iter().map(|(_, value)| value)))?;
        Ok(())
    }
}

/// Reads the library once, before anything is copied: is it one we know, which songs are already
/// in it, and where will the new ones go.
pub fn plan(database: &Path, songs: &[Song]) -> Result<Plan> {
    let db = open_copy(database)?;
    Layout::read(&db)?;

    let here = local_songs(&db)?;
    let mut taken: HashSet<String> = db
        .prepare("SELECT upper(location) FROM item_extra WHERE location != ''")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;

    let mut plan = Plan { songs: vec![], covers: BTreeMap::new(), already_there: vec![] };
    let mut seen = HashSet::new();
    for (i, song) in songs.iter().enumerate() {
        let key = song_key(&song.title, &song.artist, &song.album);
        if here.contains(&key) || !seen.insert(key) {
            plan.already_there.push(i);
            continue;
        }
        if let Some(cover) = song.cover
            && !plan.covers.contains_key(&cover)
        {
            plan.covers.insert(cover, new_cover(&db)?);
        }
        plan.songs.push((song.clone(), place(&mut taken, &song.extension)));
    }
    Ok(plan)
}

fn song_key(title: &str, artist: &str, album: &str) -> [String; 3] {
    [title, artist, album].map(collate::fold)
}

/// The songs with a file of their own in the music folders. Songs from Apple Music don't count:
/// having the streaming version is no reason not to add your own.
fn local_songs(db: &Connection) -> Result<HashSet<[String; 3]>> {
    Ok(db
        .prepare(&format!(
            "SELECT e.title, IFNULL(a.item_artist, ''), IFNULL(l.album, '')
             FROM item i JOIN item_extra e USING (item_pid)
             JOIN base_location b USING (base_location_id)
             LEFT JOIN item_artist a USING (item_artist_pid)
             LEFT JOIN album l USING (album_pid)
             WHERE e.location != '' AND b.path LIKE '{MUSIC_FOLDER}/F%'"
        ))?
        .query_map([], |row| {
            Ok(song_key(
                &row.get::<_, String>(0)?,
                &row.get::<_, String>(1)?,
                &row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<_, _>>()?)
}

/// Named like Apple's own sync does: one of fifty folders and four letters.
fn place(taken: &mut HashSet<String>, extension: &str) -> Placement {
    let mut rng = rand::rng();
    loop {
        let name: String = (0..4).map(|_| rng.random_range('A'..='Z')).collect();
        let file_name = format!("{name}.{extension}");
        if taken.insert(file_name.to_uppercase()) {
            return Placement { folder: format!("F{:02}", rng.random_range(0..50)), file_name };
        }
    }
}

/// iOS reads a synced cover's token as an unsigned 32-bit number. Apple's sync counts up from 100,
/// so the upper half is free.
fn new_cover(db: &Connection) -> Result<Cover> {
    loop {
        let token = rand::rng().random_range(0x8000_0000u32..=u32::MAX).to_string();
        let used: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM artwork WHERE artwork_token = ?1)
                 OR EXISTS (SELECT 1 FROM artwork_token WHERE artwork_token = ?1)",
            [&token],
            |row| row.get(0),
        )?;
        if !used {
            return Ok(Cover { token });
        }
    }
}

/// Which of these files on the phone the library uses.
pub fn uses(database: &Path, paths: &[String]) -> Result<HashSet<String>> {
    let db = open_copy(database)?;
    let mut used = HashSet::new();
    for path in paths {
        let known: bool = if let Some(cover) = path.strip_prefix(ARTWORK_FOLDER) {
            db.query_row(
                "SELECT EXISTS (SELECT 1 FROM artwork WHERE relative_path = ?1)",
                [cover.trim_start_matches('/')],
                |row| row.get(0),
            )?
        } else {
            db.query_row(
                "SELECT EXISTS (SELECT 1 FROM item JOIN item_extra USING (item_pid) JOIN base_location USING (base_location_id)
                                WHERE path || '/' || location = ?1)",
                [path],
                |row| row.get(0),
            )?
        };
        if known {
            used.insert(path.clone());
        }
    }
    Ok(used)
}

/// Whether an old library can take the current one's place: it has to be whole, and from the same
/// iOS, which may have changed the layout since.
pub fn check_backup(backup: &Path, current: &Path) -> Result<()> {
    let version = |file: &Path| -> Result<i64> {
        Ok(open_copy(file)?.query_row("PRAGMA user_version", [], |row| row.get(0))?)
    };
    if version(backup)? != version(current)? {
        return refuse("This copy is from before an iOS update, so your iPhone can't use it any more.");
    }
    close_like_ios(backup)
}

/// Marks the library as one with a log, as iOS keeps it, and leaves no log beside it.
fn close_like_ios(database: &Path) -> Result<()> {
    let db = Connection::open(database)?;
    db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    db.close().map_err(|(_, e)| e)?;
    for beside in ["-wal", "-shm"] {
        if Path::new(&format!("{}{beside}", database.display())).exists() {
            return refuse("The updated library couldn't be closed properly. Nothing was changed.");
        }
    }
    Ok(())
}

/// A library with the planned songs added.
pub struct Merge {
    /// The finished library: one file, no log beside it.
    pub database: PathBuf,
    /// Things worth logging.
    pub notes: Vec<String>,
}

/// Adds the planned songs to `original` (a copy of the library, with its `-wal` beside it if it had
/// one) and leaves the result in `folder`.
pub fn merge(original: &Path, plan: &Plan, folder: &Path) -> Result<Merge> {
    // Fold the log into the original first, so that the comparison afterwards is with everything.
    drop(open_copy(original)?);
    let database = folder.join("merged.sqlitedb");
    std::fs::copy(original, &database)?;

    let mut db = Connection::open(&database)?;
    let tx = db.transaction()?;
    let mut writer = Writer::new(&tx)?;
    writer.file_names(plan.songs.iter().flat_map(|(song, _)| song.names()))?;
    for (song, placement) in &plan.songs {
        let cover = song.cover.map(|cover| &plan.covers[&cover]);
        writer.add(song, placement, cover)?;
    }
    let (respread, mut notes) = (writer.respread, writer.notes);
    tx.commit()?;
    db.close().map_err(|(_, e)| e)?;

    let version: i64 = Connection::open(&database)?
        .query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > NEWEST_KNOWN_LAYOUT {
        notes.push(format!("library layout {version} is newer than any this was tested with"));
    }
    check(original, &database, plan, respread)?;
    let astray = out_of_order(original, &database)?;
    if astray > 0 {
        notes.push(format!("sort order: {astray} new names sit next to one they should be further from"));
    }
    close_like_ios(&database)?;
    Ok(Merge { database, notes })
}

/// New names whose key doesn't fit between its neighbours'. Not worth stopping for: at worst a song
/// is listed a little too high or low until iOS sorts everything again.
fn out_of_order(original: &Path, merged: &Path) -> Result<i64> {
    let db = Connection::open(merged)?;
    db.execute("ATTACH DATABASE ?1 AS before", [original.to_string_lossy()])?;
    Ok(db.query_row(
        "SELECT COUNT(*) FROM (
             SELECT name, sort_key, LAG(sort_key) OVER sorted AS previous, LEAD(sort_key) OVER sorted AS next
             FROM main.sort_map WINDOW sorted AS (ORDER BY name_order)
         ) WHERE (previous > sort_key OR next < sort_key) AND name NOT IN (SELECT name FROM before.sort_map)",
        [],
        |row| row.get(0),
    )?)
}

struct Writer<'a> {
    db: &'a Connection,
    layout: Layout,
    /// `None` when this library's keys can't be reproduced.
    keys: Option<Keys>,
    /// Whether groups can be matched the way iOS does, by `grouping_key`.
    exact_groups: bool,
    now: i64,
    next_ids: HashMap<&'static str, i64>,
    folders: HashMap<String, i64>,
    covers: HashSet<String>,
    respread: bool,
    notes: Vec<String>,
}

/// A name's place in the sorted list.
#[derive(Clone, Copy)]
struct Order {
    order: i64,
    section: i64,
}

/// A name on its way into the sorted list.
struct NewName {
    name: String,
    section: i64,
    /// `None` when it can't be computed: the name is then placed by `comparable`.
    key: Option<Vec<u8>>,
    comparable: Vec<(u8, u64, String)>,
}

/// The room between two neighbours in the sorted list.
struct Gap {
    numbers: Option<Vec<i64>>,
    left_key: Option<Vec<u8>>,
    right_key: Option<Vec<u8>>,
}

/// `count` numbers evenly between two others.
fn spread(left: Option<i64>, right: Option<i64>, count: usize) -> Option<Vec<i64>> {
    let count = count as i64;
    // Zero means "no name", so the first one stays above it.
    let low = left.unwrap_or(0).max(0);
    let step = match right {
        Some(right) => (right - low) / (count + 1),
        None => ORDER_STEP,
    };
    if step < 1 || step.checked_mul(count)?.checked_add(low)? == i64::MAX {
        return None;
    }
    Some((1..=count).map(|i| low + step * i).collect())
}

/// The tables whose rows are shared by songs.
struct Group {
    table: &'static str,
    id: &'static str,
    name: &'static str,
    sort: Option<&'static str>,
    /// Every place an ID of this kind can appear, so that a new one never picks up what belonged
    /// to something deleted.
    ids_used: &'static [&'static str],
}

const ITEM_ARTIST: Group = Group {
    table: "item_artist",
    id: "item_artist_pid",
    name: "item_artist",
    sort: Some("sort_item_artist"),
    ids_used: &["SELECT MAX(item_artist_pid) FROM item_artist", "SELECT MAX(item_artist_pid) FROM item", "SELECT MAX(entity_pid) FROM entity_revision WHERE class = 2"],
};
const ALBUM_ARTIST: Group = Group {
    table: "album_artist",
    id: "album_artist_pid",
    name: "album_artist",
    sort: Some("sort_album_artist"),
    ids_used: &["SELECT MAX(album_artist_pid) FROM album_artist", "SELECT MAX(album_artist_pid) FROM item", "SELECT MAX(album_artist_pid) FROM album", "SELECT MAX(entity_pid) FROM entity_revision WHERE class = 7", "SELECT MAX(entity_pid) FROM artwork_token WHERE entity_type = 7"],
};
const ALBUM: Group = Group {
    table: "album",
    id: "album_pid",
    name: "album",
    sort: Some("sort_album"),
    ids_used: &["SELECT MAX(album_pid) FROM album", "SELECT MAX(album_pid) FROM item", "SELECT MAX(entity_pid) FROM entity_revision WHERE class = 4", "SELECT MAX(entity_pid) FROM artwork_token WHERE entity_type = 4"],
};
const GENRE: Group = Group {
    table: "genre",
    id: "genre_id",
    name: "genre",
    sort: None,
    ids_used: &["SELECT MAX(genre_id) FROM genre", "SELECT MAX(genre_id) FROM item", "SELECT MAX(entity_pid) FROM entity_revision WHERE class = 3"],
};
const COMPOSER: Group = Group {
    table: "composer",
    id: "composer_pid",
    name: "composer",
    sort: Some("sort_composer"),
    ids_used: &["SELECT MAX(composer_pid) FROM composer", "SELECT MAX(composer_pid) FROM item", "SELECT MAX(entity_pid) FROM entity_revision WHERE class = 5"],
};
const ITEM_IDS_USED: &[&str] = &[
    "SELECT MAX(item_pid) FROM item",
    "SELECT MAX(item_pid) FROM item_extra",
    "SELECT MAX(item_pid) FROM item_store",
    "SELECT MAX(item_pid) FROM item_stats",
    "SELECT MAX(item_pid) FROM item_state",
    "SELECT MAX(item_pid) FROM item_playback",
    "SELECT MAX(item_pid) FROM item_search",
    "SELECT MAX(item_pid) FROM item_video",
    "SELECT MAX(item_pid) FROM chapter",
    "SELECT MAX(item_pid) FROM lyrics",
    "SELECT MAX(item_pid) FROM container_item",
    "SELECT MAX(entity_pid) FROM entity_revision WHERE class = 0",
    "SELECT MAX(entity_pid) FROM artwork_token WHERE entity_type = 0",
];

impl<'a> Writer<'a> {
    fn new(db: &'a Connection) -> Result<Self> {
        let layout = Layout::read(db)?;
        let keys = Keys::learn(db);
        let mut notes = vec![match &keys {
            Some(keys) => {
                let (matched, of) = keys.matched;
                format!("sort keys: reproduced {matched} of {of}")
            }
            None => "sort keys: can't reproduce this library's, placing names by comparison".into(),
        }];
        let exact_groups = keys.as_ref().is_some_and(|keys| groups_match(db, keys));
        if keys.is_some() && !exact_groups {
            notes.push("grouping keys: can't reproduce this library's, matching names instead".into());
        }
        Ok(Self {
            db,
            layout,
            keys,
            exact_groups,
            now: now(),
            next_ids: HashMap::new(),
            folders: HashMap::new(),
            covers: HashSet::new(),
            respread: false,
            notes,
        })
    }

    fn add(&mut self, song: &Song, placement: &Placement, cover: Option<&Cover>) -> Result<()> {
        let sort_title = collate::without_article(&song.title);
        let sort_artist = collate::without_article(&song.artist);
        let sort_album = collate::without_article(&song.album);
        let album_artist = song.album_artist_or_artist();
        let sort_album_artist = collate::without_article(album_artist);

        let item = self.next_id("item", ITEM_IDS_USED)?;
        let artist = self.group(&ITEM_ARTIST, &song.artist, item, None, &[])?;
        let sort = self.order(sort_album_artist)?;
        let extra = [
            ("sort_order", sort.order.into()),
            ("sort_order_section", sort.section.into()),
            ("name_order", self.order(album_artist)?.order.into()),
        ];
        let album_artist_id = self.group(&ALBUM_ARTIST, album_artist, item, None, &extra)?;
        let extra = [
            ("album_year", song.year.into()),
            ("all_compilations", i64::from(song.compilation).into()),
            ("keep_local_status", 2.into()),
        ];
        let album = self.group(&ALBUM, &song.album, item, Some(album_artist_id), &extra)?;
        let genre = self.group(&GENRE, &song.genre, item, None, &[])?;
        let composer = self.group(&COMPOSER, &song.composer, item, None, &[])?;

        let title_order = self.order(sort_title)?;
        let artist_order = self.order(sort_artist)?;
        let album_order = self.order(sort_album)?;
        let album_artist_order = self.order(sort_album_artist)?;
        let genre_order = self.order(&song.genre)?;
        let composer_order = self.order(collate::without_article(&song.composer))?;
        let folder = self.folder(&placement.folder)?;

        self.layout.insert(self.db, "item", &[
            ("item_pid", item.into()),
            ("media_type", 8.into()),
            ("title_order", title_order.order.into()),
            ("title_order_section", title_order.section.into()),
            ("item_artist_pid", artist.into()),
            ("item_artist_order", artist_order.order.into()),
            ("item_artist_order_section", artist_order.section.into()),
            ("series_name_order_section", SECTION_NONE.into()),
            ("album_pid", album.into()),
            ("album_order", album_order.order.into()),
            ("album_order_section", album_order.section.into()),
            ("album_artist_pid", album_artist_id.into()),
            ("album_artist_order", album_artist_order.order.into()),
            ("album_artist_order_section", album_artist_order.section.into()),
            ("composer_pid", composer.into()),
            ("composer_order", composer_order.order.into()),
            ("composer_order_section", composer_order.section.into()),
            ("genre_id", genre.into()),
            ("genre_order", genre_order.order.into()),
            ("genre_order_section", genre_order.section.into()),
            ("disc_number", song.disc.max(1).into()),
            ("track_number", song.track.into()),
            ("episode_sort_id", song.track.into()),
            ("base_location_id", folder.into()),
            ("keep_local", 1.into()),
            ("keep_local_status", 2.into()),
            ("in_my_library", 1.into()),
            ("is_compilation", i64::from(song.compilation).into()),
            ("date_added", self.now.into()),
            ("date_downloaded", self.now.into()),
        ])?;
        self.layout.insert(self.db, "item_extra", &[
            ("item_pid", item.into()),
            ("title", song.title.clone().into()),
            ("sort_title", sort_title.to_string().into()),
            ("disc_count", song.disc_count.into()),
            ("track_count", song.track_count.into()),
            ("total_time_ms", Value::Real(song.duration_ms as f64)),
            ("year", song.year.into()),
            ("location", placement.file_name.clone().into()),
            ("file_size", song.file_size.into()),
            ("integrity", Value::Blob(vec![])),
            ("date_modified", self.now.into()),
            ("media_kind", 1.into()),
            ("content_rating", i64::from(song.explicit).into()),
            ("location_kind_id", song.kind_id.into()),
            ("copyright", text_or_null(&song.copyright)),
        ])?;
        self.layout.insert(self.db, "item_playback", &[
            ("item_pid", item.into()),
            ("audio_format", song.audio_format.into()),
            ("bit_rate", song.bit_rate.into()),
            ("sample_rate", Value::Real(song.sample_rate as f64)),
            ("duration", song.samples.into()),
        ])?;
        self.layout.insert(self.db, "item_stats", &[
            ("item_pid", item.into()),
            ("date_accessed", self.now.into()),
        ])?;
        let sync_id = self.new_sync_id("item_store")?;
        self.layout.insert(self.db, "item_store", &[
            ("item_pid", item.into()),
            ("sync_id", sync_id.into()),
            ("sync_in_my_library", 1.into()),
        ])?;
        self.layout.insert(self.db, "item_search", &[
            ("item_pid", item.into()),
            ("search_title", self.order(&song.title)?.order.into()),
            ("search_album", self.order(&song.album)?.order.into()),
            ("search_artist", self.order(&song.artist)?.order.into()),
            ("search_composer", self.order(&song.composer)?.order.into()),
            ("search_album_artist", self.order(album_artist)?.order.into()),
        ])?;
        self.layout.insert(self.db, "item_video", &[("item_pid", item.into())])?;
        self.layout.insert(self.db, "chapter", &[("item_pid", item.into())])?;
        let checksum = if song.lyrics.is_empty() { 0 } else { checksum(&song.lyrics) };
        self.layout.insert(self.db, "lyrics", &[
            ("item_pid", item.into()),
            ("lyrics", song.lyrics.clone().into()),
            ("checksum", checksum.into()),
            ("pending_checksum", checksum.into()),
        ])?;
        self.finish_state(item, sync_id)?;
        if let Some(cover) = cover {
            self.cover(cover, item, album)?;
        }
        Ok(())
    }

    // ---- names

    /// Gives every name that isn't in the sorted list yet its place there. All of them at once, so
    /// that a batch spreads evenly over the room between two neighbours.
    fn file_names<'n>(&mut self, names: impl IntoIterator<Item = &'n str>) -> Result<()> {
        let mut new: Vec<NewName> = vec![];
        let mut seen = HashSet::new();
        for name in names {
            let name = sort_name(name);
            if name.is_empty() || !seen.insert(name.clone()) || self.find_order(&name)?.is_some() {
                continue;
            }
            new.push(NewName {
                section: collate::section(&name),
                key: self.keys.as_ref().and_then(|keys| keys.sort_key(&name)),
                comparable: comparable(&name),
                name,
            });
        }
        // Keys start with the section, so both ways of comparing agree on the letters.
        new.sort_by(|a, b| match (&a.key, &b.key) {
            (Some(x), Some(y)) => x.cmp(y),
            _ => (a.section, &a.comparable).cmp(&(b.section, &b.comparable)),
        });

        let mut gaps = self.gaps(&new)?;
        if gaps.iter().any(|gap| gap.numbers.is_none()) {
            // No room left between two neighbours. iOS spaces everything out again too.
            self.spread_out()?;
            gaps = self.gaps(&new)?;
        }
        let mut names = new.into_iter();
        for gap in gaps {
            let Some(numbers) = gap.numbers else {
                return refuse("There's no room to sort new names in this library. Nothing was changed.");
            };
            let mut before = gap.left_key;
            for (order, name) in numbers.into_iter().zip(names.by_ref()) {
                let key = name.key.unwrap_or_else(|| {
                    collate::key_between(before.as_deref(), gap.right_key.as_deref())
                });
                self.db
                    .prepare_cached(
                        "INSERT INTO sort_map (name, name_order, name_section, sort_key) VALUES (?1, ?2, ?3, ?4)",
                    )?
                    .execute(params![name.name, order, name.section, key])?;
                before = Some(key);
            }
        }
        Ok(())
    }

    /// Where the (sorted) new names go: for each pair of neighbours, numbers for the names between
    /// them, or none if they don't fit.
    fn gaps(&self, new: &[NewName]) -> Result<Vec<Gap>> {
        let mut lefts: Vec<(Option<i64>, usize)> = vec![];
        for name in new {
            let left = match &name.key {
                Some(key) => self
                    .db
                    .prepare_cached(
                        "SELECT name_order FROM sort_map WHERE sort_key <= ?1
                         ORDER BY sort_key DESC, name_order DESC LIMIT 1",
                    )?
                    .query_row([key], |row| row.get(0))
                    .optional()?,
                None => self.left_by_comparing(name)?,
            };
            match lefts.last_mut() {
                Some((same, count)) if *same == left => *count += 1,
                _ => lefts.push((left, 1)),
            }
        }
        lefts
            .into_iter()
            .map(|(left, count)| {
                let right: Option<i64> = self.db.query_row(
                    "SELECT MIN(name_order) FROM sort_map WHERE name_order > ?1",
                    [left.unwrap_or(i64::MIN)],
                    |row| row.get(0),
                )?;
                let key = |order: Option<i64>| -> Result<Option<Vec<u8>>> {
                    order
                        .map(|order| {
                            self.db.query_row(
                                "SELECT sort_key FROM sort_map WHERE name_order = ?1",
                                [order],
                                |row| row.get(0),
                            )
                        })
                        .transpose()
                        .map_err(Error::from)
                };
                Ok(Gap { numbers: spread(left, right, count), left_key: key(left)?, right_key: key(right)? })
            })
            .collect()
    }

    /// The last name that sorts before this one, going by the names themselves.
    fn left_by_comparing(&self, name: &NewName) -> Result<Option<i64>> {
        let mut left = None;
        let mut statement = self
            .db
            .prepare_cached("SELECT name, name_order, name_section FROM sort_map ORDER BY name_order")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let (other, order, its_section): (String, i64, i64) =
                (row.get(0)?, row.get(1)?, row.get(2)?);
            if its_section > name.section {
                break;
            }
            if its_section < name.section || comparable(&other) <= name.comparable {
                left = Some(order);
            }
        }
        Ok(left)
    }

    fn find_order(&self, name: &str) -> Result<Option<Order>> {
        Ok(self
            .db
            .prepare_cached("SELECT name_order, name_section FROM sort_map WHERE name = ?1")?
            .query_row([name], |row| Ok(Order { order: row.get(0)?, section: row.get(1)? }))
            .optional()?)
    }

    fn order(&self, name: &str) -> Result<Order> {
        let name = sort_name(name);
        if name.is_empty() {
            return Ok(Order { order: 0, section: SECTION_NONE });
        }
        match self.find_order(&name)? {
            Some(order) => Ok(order),
            None => refuse("A name went missing while sorting. Nothing was changed."),
        }
    }

    /// Everything that holds a `sort_map` number.
    const ORDERS: [(&'static str, &'static str); 15] = [
        ("item", "title_order"),
        ("item", "item_artist_order"),
        ("item", "series_name_order"),
        ("item", "album_order"),
        ("item", "album_artist_order"),
        ("item", "composer_order"),
        ("item", "genre_order"),
        ("item_search", "search_title"),
        ("item_search", "search_album"),
        ("item_search", "search_artist"),
        ("item_search", "search_composer"),
        ("item_search", "search_album_artist"),
        ("album_artist", "sort_order"),
        ("album_artist", "name_order"),
        ("container", "name_order"),
    ];

    /// Spaces the names evenly again, in the same order.
    fn spread_out(&mut self) -> Result<()> {
        self.respread = true;
        self.notes.push("sort order: ran out of room, spaced every name out again".into());
        self.db.execute_batch(&format!(
            "DROP TABLE IF EXISTS temp.respread;
             CREATE TEMP TABLE respread (old INTEGER PRIMARY KEY, new INTEGER);
             INSERT INTO temp.respread SELECT name_order, ROW_NUMBER() OVER (ORDER BY name_order) * {ORDER_STEP}
                 FROM sort_map WHERE name_order IS NOT NULL;
             UPDATE sort_map SET name_order = -1 - (SELECT new FROM temp.respread WHERE old = name_order) WHERE name_order IS NOT NULL;
             UPDATE sort_map SET name_order = -1 - name_order WHERE name_order IS NOT NULL;"
        ))?;
        for (table, column) in Self::ORDERS {
            self.db.execute(
                &format!(
                    "UPDATE {table} SET {column} = (SELECT new FROM temp.respread WHERE old = {column})
                     WHERE {column} IN (SELECT old FROM temp.respread)"
                ),
                [],
            )?;
        }
        self.db.execute_batch("DROP TABLE temp.respread")?;
        Ok(())
    }

    // ---- artists, albums, genres

    /// The group with this name, or a new one. An empty name has none.
    fn group(
        &mut self,
        group: &Group,
        name: &str,
        first_item: i64,
        album_artist: Option<i64>,
        extra: &[(&str, Value)],
    ) -> Result<i64> {
        if name.is_empty() {
            return Ok(0);
        }
        if let Some(id) = self.find_group(group, name, album_artist)? {
            return Ok(id);
        }
        let id = self.next_id(group.table, group.ids_used)?;
        let key = match &self.keys {
            Some(keys) if self.exact_groups => keys.grouping_key(name),
            _ => None,
        }
        // Not iOS's key, but as distinct as the name.
        .unwrap_or_else(|| collate::fold(name).into_bytes());
        let mut row: Vec<(&str, Value)> = vec![
            (group.id, id.into()),
            (group.name, name.to_string().into()),
            ("grouping_key", Value::Blob(key)),
            ("representative_item_pid", first_item.into()),
            ("sync_id", self.new_sync_id(group.table)?.into()),
        ];
        if let Some(sort) = group.sort {
            row.push((sort, collate::without_article(name).to_string().into()));
        }
        if let Some(album_artist) = album_artist {
            row.push(("album_artist_pid", album_artist.into()));
        }
        row.extend(extra.iter().cloned());
        self.layout.insert(self.db, group.table, &row)?;
        Ok(id)
    }

    fn find_group(&self, group: &Group, name: &str, album_artist: Option<i64>) -> Result<Option<i64>> {
        let Group { table, id, name: name_column, .. } = group;
        // An album belongs to its artist: two artists can both have a "Greatest Hits".
        let of_artist = match album_artist {
            Some(artist) => format!(" AND album_artist_pid = {artist} AND season_number = 0"),
            None => String::new(),
        };
        if self.exact_groups
            && let Some(key) = self.keys.as_ref().and_then(|keys| keys.grouping_key(name))
        {
            return Ok(self
                .db
                .prepare_cached(&format!(
                    "SELECT {id} FROM {table} WHERE grouping_key = ?1{of_artist}
                     ORDER BY {name_column} = ?2 DESC, {id} LIMIT 1"
                ))?
                .query_row(params![key, name], |row| row.get(0))
                .optional()?);
        }
        let wanted = collate::fold(name);
        let mut statement = self
            .db
            .prepare(&format!("SELECT {id}, {name_column} FROM {table} WHERE 1{of_artist} ORDER BY {name_column} = ?1 DESC, {id}"))?;
        let mut rows = statement.query([name])?;
        while let Some(row) = rows.next()? {
            if collate::fold(&row.get::<_, String>(1)?) == wanted {
                return Ok(Some(row.get(0)?));
            }
        }
        Ok(None)
    }

    // ---- numbers

    /// One above every ID in use, as iOS picks them.
    fn next_id(&mut self, kind: &'static str, used: &[&str]) -> Result<i64> {
        let next = match self.next_ids.get(kind) {
            Some(next) => *next,
            None => {
                let mut highest = 0;
                for query in used {
                    match self.db.query_row(query, [], |row| row.get::<_, Option<i64>>(0)) {
                        Ok(id) => highest = highest.max(id.unwrap_or(0)),
                        // A table only some versions have.
                        Err(rusqlite::Error::SqliteFailure(_, Some(why))) if why.starts_with("no such") => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                highest.checked_add(1).unwrap_or(0)
            }
        };
        if next <= 0 || next == i64::MAX {
            return refuse("This library's numbering has run out. Nothing was changed.");
        }
        self.next_ids.insert(kind, next + 1);
        Ok(next)
    }

    /// The number a synced thing has on the computer it came from. Any unused one will do.
    fn new_sync_id(&self, table: &str) -> Result<i64> {
        if table != "item_store" && !self.layout.0[table].contains("sync_id") {
            return Ok(1);
        }
        loop {
            let id: i64 = rand::rng().random_range((1 << 32)..i64::MAX);
            let used: bool = self
                .db
                .prepare_cached(&format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE sync_id = ?1)"))?
                .query_row([id], |row| row.get(0))?;
            if !used {
                return Ok(id);
            }
        }
    }

    fn folder(&mut self, folder: &str) -> Result<i64> {
        if let Some(id) = self.folders.get(folder) {
            return Ok(*id);
        }
        let path = format!("{MUSIC_FOLDER}/{folder}");
        let known: Option<i64> = self
            .db
            .query_row("SELECT base_location_id FROM base_location WHERE path = ?1", [&path], |r| r.get(0))
            .optional()?;
        let id = match known {
            Some(id) if id >= 250 => id,
            Some(_) => return refuse("This library numbers its folders in a way this app doesn't know. Nothing was changed."),
            None => {
                let usual = FIRST_FOLDER_ID + folder[1..].parse::<i64>().unwrap_or(0);
                let free: bool = self.db.query_row(
                    "SELECT NOT EXISTS (SELECT 1 FROM base_location WHERE base_location_id = ?1)",
                    [usual],
                    |row| row.get(0),
                )?;
                let id = if free {
                    usual
                } else {
                    self.db.query_row("SELECT MAX(base_location_id) + 1 FROM base_location", [], |r| r.get(0))?
                };
                self.layout.insert(self.db, "base_location", &[
                    ("base_location_id", id.into()),
                    ("path", path.into()),
                ])?;
                id
            }
        };
        self.folders.insert(folder.to_string(), id);
        Ok(id)
    }

    // ---- the rest

    /// iOS 26 and later keep a summary of each song in `item_state`. The library's own triggers
    /// fill most of it in; iOS adds these when it imports a song.
    fn finish_state(&self, item: i64, sync_id: i64) -> Result<()> {
        let columns: Vec<(String, String)> = self
            .db
            .prepare_cached("PRAGMA table_info(item_state)")?
            .query_map([], |row| Ok((row.get(1)?, row.get(2)?)))?
            .collect::<Result<_, _>>()?;
        if columns.is_empty() {
            return Ok(());
        }
        let has = |name: &str| columns.iter().any(|(column, _)| column == name);
        for (column, kind) in &columns {
            // The two iOS leaves empty.
            let empty = ["contained_persistent_id", "lyrics_adam_id"].contains(&column.as_str());
            if kind.eq_ignore_ascii_case("INTEGER") && !empty {
                self.db.execute(
                    &format!("UPDATE item_state SET {column} = 0 WHERE item_pid = ?1 AND {column} IS NULL"),
                    [item],
                )?;
            }
        }
        for (column, value) in [("is_placeholder", 0), ("is_valid_content_type", 1), ("sync_id", sync_id)] {
            if has(column) {
                self.db.execute(
                    &format!("UPDATE item_state SET {column} = ?2 WHERE item_pid = ?1"),
                    [item, value],
                )?;
            }
        }
        Ok(())
    }

    fn cover(&mut self, cover: &Cover, item: i64, album: i64) -> Result<()> {
        if album != 0 {
            // An album that already shows a cover keeps it.
            let has_cover: bool = self.db.query_row(
                "SELECT EXISTS (SELECT 1 FROM best_artwork_token WHERE entity_pid = ?1 AND entity_type = ?2)
                     OR EXISTS (SELECT 1 FROM artwork_token WHERE entity_pid = ?1 AND entity_type = ?2)",
                [album, ENTITY_ALBUM],
                |row| row.get(0),
            )?;
            if !has_cover {
                self.link_cover(cover, album, ENTITY_ALBUM, ARTWORK_ALBUM)?;
            }
        }
        self.link_cover(cover, item, ENTITY_ITEM, ARTWORK_ITEM)?;
        if self.covers.insert(cover.token.clone()) {
            // The picture itself counts as an album's as soon as one album shows it.
            self.layout.insert(self.db, "artwork", &[
                ("artwork_token", cover.token.clone().into()),
                ("artwork_source_type", ARTWORK_SOURCE_SYNC.into()),
                ("relative_path", cover.relative_path().into()),
                ("artwork_type", ARTWORK_ITEM.into()),
            ])?;
        }
        self.db.execute(
            "UPDATE artwork SET artwork_type = ?2 WHERE artwork_token = ?1 AND artwork_source_type = ?3
             AND EXISTS (SELECT 1 FROM artwork_token t WHERE t.artwork_token = ?1 AND t.entity_type = ?4)",
            params![cover.token, ARTWORK_ALBUM, ARTWORK_SOURCE_SYNC, ENTITY_ALBUM],
        )?;
        Ok(())
    }

    fn link_cover(&self, cover: &Cover, entity: i64, entity_type: i64, artwork_type: i64) -> Result<()> {
        self.layout.insert(self.db, "artwork_token", &[
            ("artwork_token", cover.token.clone().into()),
            ("artwork_source_type", ARTWORK_SOURCE_SYNC.into()),
            ("artwork_type", artwork_type.into()),
            ("entity_pid", entity.into()),
            ("entity_type", entity_type.into()),
        ])?;
        self.layout.insert(self.db, "best_artwork_token", &[
            ("entity_pid", entity.into()),
            ("entity_type", entity_type.into()),
            ("artwork_type", artwork_type.into()),
            ("available_artwork_token", cover.token.clone().into()),
        ])
    }
}

/// Whether this library's `grouping_key`s are the ones we'd make.
fn groups_match(db: &Connection, keys: &Keys) -> bool {
    let (mut matched, mut of) = (0, 0);
    for (name, table) in [("item_artist", "item_artist"), ("album", "album"), ("album_artist", "album_artist")] {
        let Ok(mut statement) = db.prepare(&format!(
            "SELECT {name}, grouping_key FROM {table} WHERE length(grouping_key) > 0 LIMIT 200"
        )) else {
            return false;
        };
        let Ok(rows) = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)))
        else {
            return false;
        };
        for (name, key) in rows.flatten().filter(|(name, _)| name.is_ascii()) {
            of += 1;
            matched += usize::from(keys.grouping_key(&name).as_ref() == Some(&key));
        }
    }
    of > 0 && if of < 20 { matched == of } else { matched * 10 >= of * 9 }
}

/// What's compared when the real keys aren't available: numbers by value, no case or accents.
fn comparable(name: &str) -> Vec<(u8, u64, String)> {
    let folded = collate::fold(collate::trimmed(name));
    let mut parts = vec![];
    let mut rest = folded.as_str();
    while !rest.is_empty() {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 {
            parts.push((0, rest[..digits].parse().unwrap_or(u64::MAX), String::new()));
            rest = &rest[digits..];
        } else {
            let end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
            parts.push((1, 0, rest[..end].to_string()));
            rest = &rest[end..];
        }
    }
    parts
}

/// iOS cuts names to 1,024 UTF-16 units for sorting.
fn sort_name(name: &str) -> String {
    let mut units = 0;
    name.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 1024
        })
        .collect()
}

fn text_or_null(text: &str) -> Value {
    if text.is_empty() { Value::Null } else { text.to_string().into() }
}

/// Only has to be steady and not zero: iOS compares it with itself.
fn checksum(text: &str) -> i64 {
    let digest = Sha1::digest(text.as_bytes());
    i64::from(u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) | 1)
}

/// Seconds since 2001, which is how iOS counts.
fn now() -> i64 {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    unix - 978_307_200
}

/// Proves that the merged library is the original plus the new songs, and nothing else.
fn check(original: &Path, merged: &Path, plan: &Plan, respread: bool) -> Result<()> {
    let db = Connection::open(merged)?;
    db.execute("ATTACH DATABASE ?1 AS before", [original.to_string_lossy()])?;
    let ok: String = db.query_row("PRAGMA main.integrity_check(1)", [], |row| row.get(0))?;
    if ok != "ok" {
        return refuse(format!("The updated library failed its check ({ok}). Nothing was changed."));
    }
    let number = |sql: &str| -> Result<i64> { Ok(db.query_row(sql, [], |row| row.get(0))?) };
    let failed = |what: &str| -> Result<()> {
        refuse(format!("The updated library failed its check ({what}). Nothing was changed."))
    };

    // The same layout, down to the last trigger.
    if number(
        "SELECT COUNT(*) FROM (SELECT type, name, tbl_name, sql FROM before.sqlite_schema
                               EXCEPT SELECT type, name, tbl_name, sql FROM main.sqlite_schema)",
    )? != 0
        || number("SELECT (SELECT COUNT(*) FROM before.sqlite_schema) != (SELECT COUNT(*) FROM main.sqlite_schema)")? != 0
    {
        return failed("layout");
    }

    // Every row that was there still is, exactly as it was.
    let tables: Vec<String> = db
        .prepare("SELECT name FROM before.sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for table in &tables {
        let mut columns: Vec<String> = db
            .prepare(&format!("PRAGMA before.table_info(\"{table}\")"))?
            .query_map([], |row| row.get(1))?
            .collect::<Result<_, _>>()?;
        if respread {
            // Their numbers were spread out again: that's checked by name below.
            columns.retain(|column| !Writer::ORDERS.contains(&(table.as_str(), column.as_str())));
            if table == "sort_map" {
                columns.retain(|column| column != "name_order");
            }
        }
        let columns: Vec<_> = columns.iter().map(|column| format!("\"{column}\"")).collect();
        let columns = columns.join(", ");
        let gone = number(&format!(
            "SELECT COUNT(*) FROM (SELECT {columns} FROM before.\"{table}\" EXCEPT SELECT {columns} FROM main.\"{table}\")"
        ))?;
        if gone != 0 {
            return failed(&format!("{gone} rows of {table} changed"));
        }
    }
    if respread {
        for (table, column) in Writer::ORDERS {
            let id = if table == "item_search" { "item_pid" } else { &format!("{table}_pid") };
            let moved = number(&format!(
                "SELECT COUNT(*) FROM before.{table} o JOIN main.{table} n USING ({id})
                 LEFT JOIN before.sort_map os ON os.name_order = o.{column}
                 LEFT JOIN main.sort_map ns ON ns.name_order = n.{column}
                 WHERE os.name IS NOT ns.name"
            ))?;
            if moved != 0 {
                return failed(&format!("{moved} rows of {table} sorted under another name"));
            }
        }
    }

    // Each new song, whole.
    let added = plan.songs.len() as i64;
    let mut companions = vec!["item", "item_extra", "item_playback", "item_stats", "item_store", "item_search", "item_video", "chapter", "lyrics"];
    if tables.iter().any(|table| table == "item_state") {
        companions.push("item_state");
    }
    for table in companions {
        let grew = number(&format!(
            "SELECT (SELECT COUNT(*) FROM main.{table}) - (SELECT COUNT(*) FROM before.{table})"
        ))?;
        if grew != added {
            return failed(&format!("{table} grew by {grew}, not {added}"));
        }
    }
    let whole = number(
        "SELECT COUNT(*) FROM main.item i
         JOIN main.item_extra e USING (item_pid) JOIN main.item_store s USING (item_pid)
         JOIN main.base_location b USING (base_location_id)
         JOIN main.item_artist USING (item_artist_pid)
         JOIN main.album USING (album_pid)
         JOIN main.album_artist aa ON aa.album_artist_pid = i.album_artist_pid
         JOIN main.sort_map t ON t.name_order = i.title_order AND t.name = e.sort_title
         WHERE i.item_pid NOT IN (SELECT item_pid FROM before.item)
           AND i.in_my_library = 1 AND i.base_location_id >= 250 AND e.location != ''
           AND s.sync_id != 0 AND s.store_saga_id = 0",
    )?;
    if whole != added {
        return failed(&format!("{whole} of {added} new songs are complete"));
    }
    Ok(())
}
