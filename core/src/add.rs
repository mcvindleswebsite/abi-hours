//! Adding songs, start to finish.
//!
//! 1. Copy the library off the phone, and see which songs are new and what to call their files.
//! 2. Copy the songs and covers to the phone. Nothing knows about them yet.
//! 3. Copy the library again, since Music may have changed it meanwhile, and add the songs to it.
//! 4. Put the result next to the real one, read it back, and check that the real one is unchanged.
//! 5. Swap them, which takes a moment, and restart the phone right away: until then Music still has
//!    the old one open.
//!
//! Up to step 5 nothing that Music uses has been touched, so if anything goes wrong the copies are
//! removed and that's that. The old library is kept in this app, to go back to.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha1::{Digest as _, Sha1};

use crate::library::{self, Plan, Song};
use crate::link::{Link, Way};
use crate::phone::{Phone, Stamp};
use crate::trouble::{Kind, Result, Trouble, note};

const LIBRARY: &str = "iTunes_Control/iTunes/MediaLibrary.sqlitedb";
/// The new library's name until it takes the old one's place.
const NEW_LIBRARY: &str = "iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin";
/// And its name while it's being copied.
const PART: &str = "iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin-part";
/// The old library's name, for the moment it's in the way.
const OLD_LIBRARY: &str = "iTunes_Control/iTunes/MediaLibrary.sqlitedb.loadin-old";
/// Kept free on the phone, on top of what the songs need.
const SPARE: u64 = 300_000_000;
/// Old libraries kept to go back to.
const BACKUPS: usize = 3;

/// The way to the phone. A trait so that the tests can bring their own phone.
pub trait Connect: Send {
    fn connect(&mut self) -> impl Future<Output = Result<Phone>> + Send;
    fn restart(&mut self) -> impl Future<Output = Result<()>> + Send;
}

/// The real one.
pub struct Wire {
    way: Way,
    link: Option<Link>,
}

impl Wire {
    pub fn new(way: Way) -> Self {
        Self { way, link: None }
    }
}

impl Connect for Wire {
    async fn connect(&mut self) -> Result<Phone> {
        self.link = None;
        let link = self.link.insert(Link::open(&self.way).await?);
        link.phone().await
    }

    async fn restart(&mut self) -> Result<()> {
        if let Some(link) = &mut self.link
            && link.restart().await.is_ok()
        {
            return Ok(());
        }
        self.link = None;
        self.link.insert(Link::open(&self.way).await?).restart().await
    }
}

/// Where things are on this side.
pub struct Places {
    /// For what's being worked on. Emptied before and after.
    pub work: PathBuf,
    /// Where old libraries are kept.
    pub backups: PathBuf,
}

pub struct Item {
    pub song: Song,
    pub audio: PathBuf,
    /// A JPEG.
    pub cover: Option<PathBuf>,
}

/// How far along it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Connecting,
    Reading,
    /// Copying song `index` (from 0) of `count`. `song` is how much of it is there and `done` how
    /// much of everything, 0 to 1.
    Copying { index: usize, count: usize, song: f64, done: f64 },
    Adding,
    Saving,
    /// From here on it can't be cancelled.
    Swapping,
    Restarting,
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub added: usize,
    /// Positions of songs that were in the library already.
    pub already_there: Vec<usize>,
    /// Whether the phone took the order to restart.
    pub restarting: bool,
}

pub type Report = Arc<dyn Fn(Step) + Send + Sync>;

pub struct Job<C: Connect> {
    connect: C,
    phone: Option<Phone>,
    /// Whether a file can take another's place on this phone in one go.
    replaces: bool,
    places: Places,
    /// Set when the person presses Cancel.
    cancel: Arc<AtomicBool>,
    report: Report,
}

/// A library copied off the phone, with what it looked like at the time.
struct Snapshot {
    file: PathBuf,
    library: Option<Stamp>,
    log: Option<Stamp>,
}

impl<C: Connect> Job<C> {
    pub fn new(connect: C, places: Places, cancel: Arc<AtomicBool>, report: Report) -> Self {
        Self { connect, phone: None, replaces: true, places, cancel, report }
    }

    /// Does something with the phone, connecting again if the connection drops. Whatever it is must
    /// be fine to do twice.
    async fn with<T>(&mut self, mut what: impl AsyncFnMut(&mut Phone) -> Result<T>) -> Result<T> {
        let mut tries = 0;
        loop {
            let result = match &mut self.phone {
                Some(phone) => what(phone).await,
                None => match self.connect.connect().await {
                    Ok(phone) => what(self.phone.insert(phone)).await,
                    Err(e) => Err(e),
                },
            };
            match result {
                Err(e) if e.kind == Kind::Lost && tries < 3 => {
                    tries += 1;
                    note(format!("trying again ({tries}): {}", e.message));
                    self.phone = None;
                    tokio::time::sleep(Duration::from_millis(500 * tries)).await;
                }
                result => return result,
            }
        }
    }

    fn go_on(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) { Err(Trouble::cancelled()) } else { Ok(()) }
    }

    /// Checks that the phone can be reached and has a library.
    pub async fn check(mut self) -> Result<()> {
        (self.report)(Step::Connecting);
        let there = self.with(async |phone| phone.stamp(LIBRARY).await).await?;
        there.map(|_| ()).ok_or_else(no_library)
    }

    pub async fn restart(mut self) -> Result<()> {
        (self.report)(Step::Restarting);
        self.connect.restart().await
    }

    /// Adds the songs. `restart` says whether to restart the phone at the end, which is needed for
    /// them to show up.
    pub async fn add(mut self, items: &[Item], restart: bool) -> Result<Outcome> {
        self.clear_work()?;
        let result = self.add_all(items).await;
        self.clear_work()?;
        let mut outcome = result?;
        if outcome.added > 0 {
            self.finish(restart, &mut outcome).await;
        }
        Ok(outcome)
    }

    async fn add_all(&mut self, items: &[Item]) -> Result<Outcome> {
        (self.report)(Step::Connecting);
        let first = self.snapshot("first").await?;
        self.clear_leftovers(&first.file).await;

        let songs: Vec<Song> = items.iter().map(|item| item.song.clone()).collect();
        let plan = library::plan(&first.file, &songs)?;
        let mut outcome = Outcome { already_there: plan.already_there.clone(), ..Outcome::default() };
        if plan.songs.is_empty() {
            note("nothing new to add");
            return Ok(outcome);
        }
        let result = self.put_in_place(&plan, items).await;
        if let Err(e) = &result {
            note(format!("gave up: {e}"));
            // If it's not clear which library the phone has now, that can wait until next time.
            if e.kind != Kind::Restart {
                self.remove_uploads().await;
            }
        }
        result?;
        outcome.added = plan.songs.len();
        Ok(outcome)
    }

    /// Everything between deciding what to add and the swap.
    async fn put_in_place(&mut self, plan: &Plan, items: &[Item]) -> Result<()> {
        self.copy(plan, items).await?;

        let mut tries = 0;
        loop {
            let snapshot = self.snapshot("latest").await?;
            (self.report)(Step::Adding);
            let merge = library::merge(&snapshot.file, plan, &self.places.work)?;
            merge.notes.iter().for_each(note);
            self.go_on()?;
            (self.report)(Step::Saving);
            self.upload_library(&merge.database).await?;
            self.go_on()?;
            if self.unchanged(&snapshot).await? {
                self.keep(&snapshot.file);
                self.swap().await?;
                self.forget_uploads();
                note(format!("added {} songs", plan.songs.len()));
                return Ok(());
            }
            tries += 1;
            note(format!("Music changed the library meanwhile ({tries})"));
            if tries == 5 {
                return Err(Trouble::other("Music keeps changing your library right now. Pause what's playing, let downloads finish, and try again. Nothing was changed."));
            }
            tokio::time::sleep(Duration::from_secs(tries)).await;
        }
    }

    async fn finish(&mut self, restart: bool, outcome: &mut Outcome) {
        if !restart {
            return;
        }
        (self.report)(Step::Restarting);
        match self.connect.restart().await {
            Ok(()) => outcome.restarting = true,
            Err(e) => note(format!("couldn't restart: {e}")),
        }
    }

    /// Goes back to a library kept earlier.
    pub async fn restore(mut self, backup: &Path, restart: bool) -> Result<Outcome> {
        self.clear_work()?;
        let result = self.put_back(backup).await;
        self.clear_work()?;
        result?;
        let mut outcome = Outcome::default();
        self.finish(restart, &mut outcome).await;
        Ok(outcome)
    }

    async fn put_back(&mut self, backup: &Path) -> Result<()> {
        (self.report)(Step::Connecting);
        let snapshot = self.snapshot("latest").await?;
        let copy = self.places.work.join("restore.sqlitedb");
        std::fs::copy(backup, &copy)?;
        library::check_backup(&copy, &snapshot.file)?;
        (self.report)(Step::Saving);
        self.upload_library(&copy).await?;
        if !self.unchanged(&snapshot).await? {
            self.remove_new_library().await?;
            return Err(Trouble::other("Music changed your library just now. Try again."));
        }
        self.keep(&snapshot.file);
        self.swap().await?;
        note("went back to an earlier library");
        Ok(())
    }

    // ---- the library

    /// Copies the library with its log, which is where its latest changes are.
    async fn snapshot(&mut self, name: &str) -> Result<Snapshot> {
        let file = self.places.work.join(format!("{name}.sqlitedb"));
        let log = PathBuf::from(format!("{}-wal", file.display()));
        (self.report)(Step::Reading);
        for _ in 0..5 {
            self.go_on()?;
            for old in [&file, &log, &PathBuf::from(format!("{}-shm", file.display()))] {
                _ = std::fs::remove_file(old);
            }
            let (before, after) = self
                .with(async |phone| {
                    let before = stamps(phone).await?;
                    if !phone.download(LIBRARY, &file, &mut |_| {}).await? {
                        return Err(no_library());
                    }
                    if !phone.download(&format!("{LIBRARY}-wal"), &log, &mut |_| {}).await? {
                        _ = std::fs::remove_file(&log);
                    }
                    Ok((before, stamps(phone).await?))
                })
                .await?;
            if before == after {
                let (library, log) = after;
                return Ok(Snapshot { file, library, log });
            }
            note("the library changed while it was being copied");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(Trouble::other("Music keeps changing your library right now. Pause what's playing, let downloads finish, and try again. Nothing was changed."))
    }

    async fn unchanged(&mut self, snapshot: &Snapshot) -> Result<bool> {
        let now = self.with(stamps).await?;
        Ok(now == (snapshot.library.clone(), snapshot.log.clone()))
    }

    /// Puts a library next to the real one, and reads it back to be sure.
    async fn upload_library(&mut self, file: &Path) -> Result<()> {
        let back = self.places.work.join("readback.sqlitedb");
        let nothing = self.places.work.join("nothing");
        std::fs::write(&nothing, b"-")?;
        let wanted = fingerprint(file)?;
        self.replaces = self
            .with(async |phone| {
                phone.upload(file, PART, &mut |_| true).await?;
                // A rehearsal: can a file take the place of another here, as it should in the swap?
                // Whether iOS allows that isn't written down anywhere.
                phone.upload(&nothing, NEW_LIBRARY, &mut |_| true).await?;
                let replaces = match phone.rename(PART, NEW_LIBRARY).await {
                    Ok(()) => true,
                    Err(e) if e.kind == Kind::Other => {
                        phone.remove(NEW_LIBRARY).await?;
                        phone.rename(PART, NEW_LIBRARY).await?;
                        false
                    }
                    Err(e) => return Err(e),
                };
                phone.download(NEW_LIBRARY, &back, &mut |_| {}).await?;
                Ok(replaces)
            })
            .await?;
        let same = fingerprint(&back)? == wanted;
        _ = std::fs::remove_file(&back);
        if same { Ok(()) } else { Err(Trouble::other("The new library didn't arrive in one piece. Nothing was changed. Try again.")) }
    }

    /// The moment that counts. The old library's log goes first, or it would be taken for the new
    /// one's. Written so that it can be picked up wherever it was cut off.
    async fn swap(&mut self) -> Result<()> {
        (self.report)(Step::Swapping);
        let replaces = self.replaces;
        note(if replaces { "swapping in one go" } else { "swapping by moving the old library aside" });
        self.with(async |phone| {
            if phone.stamp(NEW_LIBRARY).await?.is_some() {
                if phone.stamp(LIBRARY).await?.is_some() {
                    phone.remove(&format!("{LIBRARY}-shm")).await?;
                    phone.remove(&format!("{LIBRARY}-wal")).await?;
                    if !replaces {
                        phone.remove(OLD_LIBRARY).await?;
                        phone.rename(LIBRARY, OLD_LIBRARY).await?;
                    }
                }
                if let Err(e) = phone.rename(NEW_LIBRARY, LIBRARY).await {
                    if !replaces && e.kind != Kind::Lost {
                        phone.rename(OLD_LIBRARY, LIBRARY).await?;
                    }
                    return Err(e);
                }
            }
            if replaces { Ok(()) } else { phone.remove(OLD_LIBRARY).await }
        })
        .await
        .map_err(|e| {
            note(format!("the swap failed: {e}"));
            Trouble::new(Kind::Restart, "The connection dropped at the last step. Restart your iPhone now, then check Music: either all of the songs are there, or none are and you can add them again.")
        })
    }

    async fn remove_new_library(&mut self) -> Result<()> {
        self.with(async |phone| {
            phone.remove(PART).await?;
            phone.remove(NEW_LIBRARY).await
        })
        .await
    }

    /// Keeps the library as it was.
    fn keep(&self, file: &Path) {
        let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let kept = std::fs::create_dir_all(&self.places.backups)
            .and_then(|()| std::fs::copy(file, self.places.backups.join(format!("{seconds}.sqlitedb"))));
        if let Err(e) = kept {
            note(format!("couldn't keep the old library: {e}"));
        }
        let mut old: Vec<PathBuf> = std::fs::read_dir(&self.places.backups)
            .map(|files| files.flatten().map(|file| file.path()).filter(|path| path.extension().is_some_and(|e| e == "sqlitedb")).collect())
            .unwrap_or_default();
        old.sort();
        for path in old.iter().rev().skip(BACKUPS) {
            _ = std::fs::remove_file(path);
        }
    }

    // ---- songs and covers

    async fn copy(&mut self, plan: &Plan, items: &[Item]) -> Result<()> {
        let mut covers: Vec<(PathBuf, String)> = vec![];
        for (number, cover) in &plan.covers {
            let file = items.iter().find(|item| item.song.cover == Some(*number)).and_then(|item| item.cover.clone());
            covers.push((file.ok_or_else(|| Trouble::other("A cover went missing."))?, cover.path()));
        }
        // The plan's songs are the items in order, less those already there.
        let new = items.iter().enumerate().filter(|(i, _)| !plan.already_there.contains(i)).map(|(_, item)| item);
        let songs: Vec<(PathBuf, String)> =
            new.zip(&plan.songs).map(|(item, (_, placement))| (item.audio.clone(), placement.path())).collect();

        let size = |file: &PathBuf| std::fs::metadata(file).map(|m| m.len());
        let mut total = 0;
        for (file, _) in covers.iter().chain(&songs) {
            total += size(file)?;
        }
        if let Some(free) = self.with(async |phone| phone.free_space().await).await?
            && free < total + SPARE
        {
            let short = (total + SPARE - free).div_ceil(1_000_000);
            return Err(Trouble::new(Kind::Space, format!("Your iPhone needs {short} MB more free space for these songs.")));
        }

        let paths: Vec<&str> = covers.iter().chain(&songs).map(|(_, path)| path.as_str()).collect();
        self.remember_uploads(&paths)?;
        note(format!("copying {} songs and {} covers, {} MB", songs.len(), covers.len(), total / 1_000_000));

        let mut before = 0;
        let count = songs.len();
        let files = covers.iter().map(|cover| (None, cover)).chain(songs.iter().enumerate().map(|(i, song)| (Some(i), song)));
        for (index, (file, path)) in files {
            self.go_on()?;
            let its_size = size(file)?;
            let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder).to_string();
            let (report, cancel) = (self.report.clone(), self.cancel.clone());
            self.with(async |phone| {
                let mut done = before;
                phone.make_folder(&folder).await?;
                phone
                    .upload(file, path, &mut |bytes| {
                        done += bytes;
                        report(Step::Copying {
                            index: index.unwrap_or(0),
                            count,
                            // Covers come first, and don't count as the song.
                            song: if index.is_some() { (done - before) as f64 / its_size.max(1) as f64 } else { 0.0 },
                            done: done as f64 / total.max(1) as f64,
                        });
                        !cancel.load(Ordering::Relaxed)
                    })
                    .await
            })
            .await?;
            before += its_size;
        }
        Ok(())
    }

    // ---- cleaning up

    /// Empties the work folder, except for the note about copied files.
    fn clear_work(&self) -> Result<()> {
        std::fs::create_dir_all(&self.places.work)?;
        for file in std::fs::read_dir(&self.places.work)?.flatten() {
            if file.path() != self.uploads() {
                _ = std::fs::remove_file(file.path());
            }
        }
        Ok(())
    }

    /// Written down before copying starts, so that files are never left behind unnoticed, not even
    /// if this app is closed halfway.
    fn remember_uploads(&self, paths: &[&str]) -> Result<()> {
        std::fs::write(self.uploads(), paths.join("\n"))?;
        Ok(())
    }

    fn forget_uploads(&self) {
        _ = std::fs::remove_file(self.uploads());
    }

    fn uploads(&self) -> PathBuf {
        self.places.work.join("uploads.txt")
    }

    /// Takes back what was copied for nothing.
    async fn remove_uploads(&mut self) {
        let Ok(paths) = std::fs::read_to_string(self.uploads()) else { return };
        if let Err(e) = self.remove_new_library().await {
            return note(format!("couldn't clear up: {e}"));
        }
        let paths: Vec<String> = paths.lines().map(str::to_string).collect();
        self.remove_unused(&paths, None).await;
    }

    /// Files from a run that was cut short.
    async fn clear_leftovers(&mut self, library: &Path) {
        let Ok(paths) = std::fs::read_to_string(self.uploads()) else { return };
        note("clearing up after an earlier try");
        if let Err(e) = self.remove_new_library().await {
            return note(format!("couldn't clear up: {e}"));
        }
        let paths: Vec<String> = paths.lines().map(str::to_string).collect();
        self.remove_unused(&paths, Some(library)).await;
    }

    async fn remove_unused(&mut self, paths: &[String], library: Option<&Path>) {
        let snapshot;
        let library = match library {
            Some(library) => library,
            None => {
                self.phone = None;
                // Cancelled or not, this has to run.
                self.cancel = Arc::default();
                match self.snapshot("cleanup").await {
                    Ok(copy) => snapshot = copy,
                    Err(e) => return note(format!("couldn't clear up: {e}")),
                }
                &snapshot.file
            }
        };
        let used = match library::uses(library, paths) {
            Ok(used) => used,
            Err(e) => return note(format!("couldn't clear up: {e}")),
        };
        let mut removed = 0;
        for path in paths.iter().filter(|path| !used.contains(*path)) {
            // Only ever in the two places songs and covers go.
            if !path.starts_with(&format!("{}/", library::MUSIC_FOLDER)) && !path.starts_with(&format!("{}/", library::ARTWORK_FOLDER)) {
                continue;
            }
            match self.with(async |phone| phone.remove(path).await).await {
                Ok(()) => removed += 1,
                Err(e) => return note(format!("couldn't clear up: {e}")),
            }
        }
        note(format!("removed {removed} files that weren't needed"));
        self.forget_uploads();
    }
}

fn no_library() -> Trouble {
    Trouble::other("There's no music library on this iPhone yet. Open Music once and try again.")
}

async fn stamps(phone: &mut Phone) -> Result<(Option<Stamp>, Option<Stamp>)> {
    Ok((phone.stamp(LIBRARY).await?, phone.stamp(&format!("{LIBRARY}-wal")).await?))
}

fn fingerprint(file: &Path) -> Result<Vec<u8>> {
    let mut hash = Sha1::new();
    std::io::copy(&mut std::fs::File::open(file)?, &mut hash)?;
    Ok(hash.finalize().to_vec())
}
