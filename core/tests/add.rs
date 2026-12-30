mod common;

use common::phone::FakePhone;
use common::{Options, make_library, song};
use loadin_core::add::{Item, Job, Outcome, Places, Step};
use loadin_core::trouble::{Kind, Trouble};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

const LIBRARY: &str = "iTunes_Control/iTunes/MediaLibrary.sqlitedb";

struct Scene {
    dir: TempDir,
    phone: FakePhone,
    /// Music, which has the library open the whole time.
    music: Arc<Mutex<Connection>>,
    steps: Arc<Mutex<Vec<Step>>>,
    cancel: Arc<AtomicBool>,
}

impl Scene {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("phone");
        std::fs::create_dir_all(root.join("iTunes_Control/iTunes")).unwrap();
        // Making it takes a while, so once will do.
        static TEMPLATE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let template = TEMPLATE.get_or_init(|| {
            let file = dir.path().join("template.sqlitedb");
            make_library(&file, &Options::default());
            std::fs::read(file).unwrap()
        });
        std::fs::write(root.join(LIBRARY), template).unwrap();
        let music = Connection::open(root.join(LIBRARY)).unwrap();
        // Something that's only in the log so far.
        music.execute_batch("PRAGMA wal_autocheckpoint = 0; UPDATE item_stats SET play_count_user = 777 WHERE item_pid = (SELECT MIN(item_pid) FROM item);").unwrap();
        for i in 0..3 {
            std::fs::write(dir.path().join(format!("{i}.mp3")), vec![i as u8 + 1; 700_000]).unwrap();
        }
        std::fs::write(dir.path().join("cover.jpg"), b"a picture").unwrap();
        Self {
            phone: FakePhone::new(&root),
            dir,
            music: Arc::new(Mutex::new(music)),
            steps: Arc::default(),
            cancel: Arc::default(),
        }
    }

    fn items(&self) -> Vec<Item> {
        (0..3)
            .map(|i| {
                let mut song = song(&format!("Demo {i}"), "Vindle", "Tapes");
                let cover = (i < 2).then(|| self.dir.path().join("cover.jpg"));
                song.cover = cover.is_some().then_some(7);
                song.file_size = 700_000;
                Item { song, audio: self.dir.path().join(format!("{i}.mp3")), cover }
            })
            .collect()
    }

    fn places(&self) -> Places {
        Places { work: self.dir.path().join("work"), backups: self.dir.path().join("backups") }
    }

    fn job(&self) -> Job<FakePhone> {
        let steps = self.steps.clone();
        Job::new(self.phone.clone(), self.places(), self.cancel.clone(), Arc::new(move |step| steps.lock().unwrap().push(step)))
    }

    async fn add(&self) -> Result<Outcome, Trouble> {
        self.job().add(&self.items(), true).await
    }

    fn path(&self, path: &str) -> PathBuf {
        self.phone.root.join(path)
    }

    /// The library as a freshly started phone would open it.
    fn library(&self) -> Connection {
        let copy = self.dir.path().join("look.sqlitedb");
        for suffix in ["", "-wal"] {
            let from = PathBuf::from(format!("{}{suffix}", self.path(LIBRARY).display()));
            let to = format!("{}{suffix}", copy.display());
            _ = std::fs::remove_file(&to);
            if from.exists() {
                std::fs::copy(from, to).unwrap();
            }
        }
        _ = std::fs::remove_file(format!("{}-shm", copy.display()));
        let db = Connection::open(copy).unwrap();
        assert_eq!(text(&db, "PRAGMA integrity_check"), "ok");
        db
    }

    /// Every file under the phone's folders, less the library itself.
    fn files(&self) -> Vec<String> {
        fn walk(folder: &Path, root: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    walk(&entry.path(), root, found);
                } else {
                    found.push(entry.path().strip_prefix(root).unwrap().display().to_string());
                }
            }
        }
        let mut found = vec![];
        walk(&self.phone.root, &self.phone.root, &mut found);
        found.retain(|file| !file.starts_with(LIBRARY) || file.contains(".loadin"));
        found.sort();
        found
    }

    /// The library has the songs, each with its file and cover, and what was there before.
    fn assert_added(&self) {
        let db = self.library();
        let songs: Vec<(String, String, Option<String>)> = db
            .prepare(
                "SELECT title, path || '/' || location, relative_path FROM item JOIN item_extra USING (item_pid) JOIN base_location USING (base_location_id)
                 LEFT JOIN best_artwork_token b ON b.entity_pid = item_pid AND b.entity_type = 0
                 LEFT JOIN artwork ON artwork_token = available_artwork_token WHERE title LIKE 'Demo %' ORDER BY title",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(songs.len(), 3);
        for (i, (title, path, cover)) in songs.iter().enumerate() {
            assert_eq!(*title, format!("Demo {i}"));
            assert!(std::fs::read(self.path(path)).unwrap() == vec![i as u8 + 1; 700_000], "{title}");
            assert_eq!(cover.is_some(), i < 2);
            if let Some(cover) = cover {
                assert_eq!(std::fs::read(self.path("iTunes_Control/iTunes/Artwork/Originals").join(cover)).unwrap(), b"a picture");
            }
        }
        assert_eq!(number(&db, "SELECT COUNT(*) FROM item_stats WHERE play_count_user = 777"), 1);
        // Three songs and the cover two of them share, and nothing left behind.
        assert_eq!(self.files().len(), 4, "{:?}", self.files());
    }

    /// Nothing happened, as far as the phone can tell.
    fn assert_untouched(&self) {
        let db = self.library();
        assert_eq!(number(&db, "SELECT COUNT(*) FROM item_extra WHERE title LIKE 'Demo %'"), 0);
        assert_eq!(number(&db, "SELECT COUNT(*) FROM item_stats WHERE play_count_user = 777"), 1);
        assert_eq!(self.files(), Vec::<String>::new());
    }
}

fn number(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}
fn text(db: &Connection, sql: &str) -> String {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn adds_songs_and_restarts() {
    let scene = Scene::new();
    let outcome = scene.add().await.unwrap();
    assert_eq!(outcome, Outcome { added: 3, already_there: vec![], restarting: true });
    assert_eq!(scene.phone.script.lock().unwrap().restarts, 1);
    scene.assert_added();

    // The swap: the old log goes, then the new library takes over, then only the restart.
    let requests = scene.phone.script.lock().unwrap().requests.clone();
    let last: Vec<&str> = requests.iter().rev().take(3).rev().map(String::as_str).collect();
    let l = LIBRARY;
    assert_eq!(last, [format!("remove {l}-shm"), format!("remove {l}-wal"), format!("rename {l}.loadin {l}")]);
    for beside in ["-wal", "-shm"] {
        assert!(!scene.path(&format!("{l}{beside}")).exists());
    }

    // Nothing left lying around on this side either.
    assert_eq!(std::fs::read_dir(scene.places().work).unwrap().count(), 0);

    // Marked as a library with a log, like the one it replaces.
    let bytes = std::fs::read(scene.path(l)).unwrap();
    assert_eq!(bytes[18..20], [2, 2]);

    // The old one is kept, whole.
    let kept: Vec<_> = std::fs::read_dir(scene.places().backups).unwrap().flatten().collect();
    assert_eq!(kept.len(), 1);
    let old = Connection::open(kept[0].path()).unwrap();
    assert_eq!(number(&old, "SELECT COUNT(*) FROM item_stats WHERE play_count_user = 777"), 1);
    assert_eq!(number(&old, "SELECT COUNT(*) FROM item_extra WHERE title LIKE 'Demo %'"), 0);

    let steps = scene.steps.lock().unwrap();
    assert_eq!(steps.first(), Some(&Step::Connecting));
    assert_eq!(steps.last(), Some(&Step::Restarting));
    let copied: Vec<f64> = steps.iter().filter_map(|s| if let Step::Copying { done, .. } = s { Some(*done) } else { None }).collect();
    assert!(copied.is_sorted() && (copied.last().unwrap() - 1.0).abs() < 1e-9, "{copied:?}");
}

#[tokio::test]
async fn survives_the_connection_dropping_anywhere() {
    // No need to really wait between tries.
    tokio::time::pause();
    for strict in [false, true] {
        let calm = Scene::new();
        calm.phone.script.lock().unwrap().strict = strict;
        calm.add().await.unwrap();
        calm.assert_added();
        let count = calm.phone.script.lock().unwrap().requests.len();
        assert!(count > 40, "{count}");
        for drop_at in 0..count {
            for drop_after_doing in [false, true] {
                let scene = Scene::new();
                {
                    let mut script = scene.phone.script.lock().unwrap();
                    script.strict = strict;
                    script.drop_at = Some(drop_at);
                    script.drop_after_doing = drop_after_doing;
                }
                let outcome = scene.add().await;
                let place = format!("request {drop_at}, done: {drop_after_doing}, strict: {strict}");
                assert!(outcome.is_ok(), "{place}: {outcome:?}");
                assert_eq!(scene.phone.script.lock().unwrap().connections, 2, "{place}");
                scene.assert_added();
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn keeps_what_music_did_meanwhile() {
    let scene = Scene::new();
    let music = scene.music.clone();
    let mut uploads = 0;
    scene.phone.script.lock().unwrap().before = Some(Box::new(move |request| {
        if request.starts_with("create iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin") {
            uploads += 1;
            // A song is played while the new library is on its way, twice.
            if uploads <= 2 {
                music.lock().unwrap().execute("UPDATE item_stats SET play_count_user = 9000 + ?1 WHERE item_pid = (SELECT MAX(item_pid) FROM item)", [uploads]).unwrap();
            }
        }
    }));
    scene.add().await.unwrap();
    scene.assert_added();
    let highest = "SELECT play_count_user FROM item_stats WHERE play_count_user > 9000";
    assert_eq!(number(&scene.library(), highest), 9002);
}

#[tokio::test(start_paused = true)]
async fn gives_up_if_music_wont_sit_still() {
    let scene = Scene::new();
    let music = scene.music.clone();
    scene.phone.script.lock().unwrap().before = Some(Box::new(move |request| {
        if request.starts_with("create iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin") {
            music.lock().unwrap().execute("UPDATE item_stats SET play_count_recent = play_count_recent + 1", []).unwrap();
        }
    }));
    let e = scene.add().await.unwrap_err();
    assert!(e.message.contains("keeps changing"), "{e}");
    scene.assert_untouched();
    assert_eq!(scene.phone.script.lock().unwrap().restarts, 0);
}

#[tokio::test]
async fn stops_when_theres_no_room() {
    let scene = Scene::new();
    scene.phone.script.lock().unwrap().free_space = Some(200_000_000);
    let e = scene.add().await.unwrap_err();
    assert_eq!(e.kind, Kind::Space);
    assert!(e.message.contains("103 MB"), "{e}");
    scene.assert_untouched();
}

#[tokio::test]
async fn cancelling_leaves_nothing_behind() {
    for at in ["write", "create iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin"] {
        let scene = Scene::new();
        let cancel = scene.cancel.clone();
        let mut seen = 0;
        scene.phone.script.lock().unwrap().before = Some(Box::new(move |request| {
            seen += usize::from(request.starts_with(at));
            if seen == 1 || at != "write" && seen > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        }));
        let e = scene.add().await.unwrap_err();
        assert_eq!(e.kind, Kind::Cancelled);
        scene.assert_untouched();
    }
}

#[tokio::test]
async fn finds_out_in_time_if_it_cant_swap() {
    let scene = Scene::new();
    scene.phone.script.lock().unwrap().refuse = Some("rename".into());
    let e = scene.add().await.unwrap_err();
    assert_eq!(e.kind, Kind::Other);
    scene.assert_untouched();

    // Refused at the last moment only: the old library goes back where it was.
    let scene = Scene::new();
    {
        let mut script = scene.phone.script.lock().unwrap();
        script.strict = true;
        script.refuse = Some("rename iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin iTunes_Control/iTunes/MediaLibrary.sqlitedb".into());
    }
    let e = scene.add().await.unwrap_err();
    assert_eq!(e.kind, Kind::Restart);
    assert_eq!(number(&scene.library(), "SELECT COUNT(*) FROM item_extra WHERE title LIKE 'Demo %'"), 0);
}

#[tokio::test(start_paused = true)]
async fn asks_for_a_restart_if_the_swap_is_cut_off() {
    for (cut, added) in [("remove iTunes_Control/iTunes/MediaLibrary.sqlitedb-wal", false), ("rename iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin iTunes_Control/iTunes/MediaLibrary.sqlitedb", true)] {
        let scene = Scene::new();
        {
            // The connection goes at that moment, and never comes back.
            let mut script = scene.phone.script.lock().unwrap();
            script.gone_after = Some(cut.into());
        }
        let e = scene.add().await.unwrap_err();
        assert_eq!(e.kind, Kind::Restart, "{e}");

        // After the restart: the songs are there or they aren't, and adding them again works.
        scene.phone.script.lock().unwrap().gone_after = None;
        let there = number(&scene.library(), "SELECT COUNT(*) FROM item_extra WHERE title LIKE 'Demo %'");
        assert_eq!(there, if added { 3 } else { 0 });
        let outcome = scene.add().await.unwrap();
        assert_eq!(outcome.added, if added { 0 } else { 3 });
        assert_eq!(scene.files().len(), 4, "{:?}", scene.files());
    }
}

#[tokio::test]
async fn clears_up_after_being_cut_off() {
    let scene = Scene::new();
    // Closed halfway through copying: the files are there, and so is the note about them.
    let left = "iTunes_Control/Music/F03/ABCD.mp3";
    std::fs::create_dir_all(scene.path("iTunes_Control/Music/F03")).unwrap();
    std::fs::write(scene.path(left), b"half a song").unwrap();
    std::fs::create_dir_all(scene.places().work).unwrap();
    std::fs::write(scene.places().work.join("uploads.txt"), format!("{left}\niTunes_Control/iTunes/MediaLibrary.sqlitedb")).unwrap();
    scene.add().await.unwrap();
    assert!(!scene.path(left).exists());
    scene.assert_added();
}

#[tokio::test]
async fn goes_back_to_the_old_library() {
    let scene = Scene::new();
    scene.add().await.unwrap();
    let backup = std::fs::read_dir(scene.places().backups).unwrap().flatten().next().unwrap().path();
    let outcome = scene.job().restore(&backup, true).await.unwrap();
    assert!(outcome.restarting);
    let db = scene.library();
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_extra WHERE title LIKE 'Demo %'"), 0);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM item_stats WHERE play_count_user = 777"), 1);

    // Not one from before an iOS update.
    Connection::open(&backup).unwrap().execute_batch("PRAGMA user_version = 2380000").unwrap();
    let e = scene.job().restore(&backup, true).await.unwrap_err();
    assert!(e.message.contains("before an iOS update"), "{e}");
}

#[tokio::test]
async fn says_when_everything_is_already_there() {
    let scene = Scene::new();
    scene.add().await.unwrap();
    let outcome = scene.add().await.unwrap();
    assert_eq!(outcome, Outcome { added: 0, already_there: vec![0, 1, 2], restarting: false });
    assert_eq!(scene.phone.script.lock().unwrap().restarts, 1);
    scene.assert_added();
}
