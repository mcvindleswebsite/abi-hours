//! What the app calls: one function that takes a request and gives an answer, both JSON.
//! The header is `include/loadin.h`.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};

use crate::add::{Item, Job, Outcome, Places, Report, Step, Wire};
use crate::library::Song;
use crate::link::{self, Way};
use crate::pair::wait::{self, Event};
use crate::tags;
use crate::trouble::{self, Result, Trouble, note};

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Request {
    /// Reads a song file. Its cover is written to `cover`, if it has one.
    Inspect { path: PathBuf, name: String, cover: PathBuf },
    /// Waits for the phone to pair, and writes the pairing file to `save`.
    Pair { name: String, save: PathBuf },
    /// Sees whether the phone can be reached.
    Check {
        #[serde(flatten)]
        phone: PhoneAt,
    },
    Add {
        #[serde(flatten)]
        phone: PhoneAt,
        songs: Vec<ToAdd>,
    },
    Restore {
        #[serde(flatten)]
        phone: PhoneAt,
        backup: PathBuf,
    },
    Restart {
        #[serde(flatten)]
        phone: PhoneAt,
    },
    /// Where to write the log from now on.
    Log { path: PathBuf },
    /// A line for the log.
    Note { line: String },
    /// The latest lines of the log.
    Recent,
}

#[derive(Deserialize)]
struct PhoneAt {
    /// The pairing file.
    pairing: PathBuf,
    /// Ports the phone advertises its pairing service on.
    #[serde(default)]
    ports: Vec<u16>,
    #[serde(default)]
    work: PathBuf,
    #[serde(default)]
    backups: PathBuf,
}

#[derive(Deserialize)]
struct ToAdd {
    song: Song,
    audio: PathBuf,
    cover: Option<PathBuf>,
}

pub type ReportFn = extern "C" fn(context: *mut c_void, json: *const c_char);

/// The app promises that both can be used from any thread while a call lasts.
#[derive(Clone, Copy)]
struct Reporter(Option<ReportFn>, *mut c_void);
unsafe impl Send for Reporter {}
unsafe impl Sync for Reporter {}

impl Reporter {
    fn send(&self, value: &Value) {
        if let (Some(report), Ok(text)) = (self.0, CString::new(value.to_string())) {
            report(self.1, text.as_ptr());
        }
    }
}

/// The request that Cancel stops: the latest one that can be.
static CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

fn cancellable() -> Arc<AtomicBool> {
    let flag = Arc::<AtomicBool>::default();
    if let Ok(mut current) = CANCEL.lock() {
        *current = Some(flag.clone());
    }
    flag
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("threads can be started")
    })
}

/// Runs a request. Blocks until it's done, so never on the main thread.
///
/// # Safety
/// `request` is a C string. `report`, if given, can be called with `context` from any thread until
/// this returns. The answer has to be freed with `loadin_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn loadin_run(request: *const c_char, report: Option<ReportFn>, context: *mut c_void) -> *mut c_char {
    let reporter = Reporter(report, context);
    let answer = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: promised by the caller.
        let request = unsafe { CStr::from_ptr(request) }.to_string_lossy();
        let request = serde_json::from_str(&request).map_err(|e| Trouble::other(format!("Bad request: {e}")))?;
        run(request, reporter)
    }));
    let answer = match answer {
        Ok(Ok(value)) => json!({ "ok": value }),
        Ok(Err(e)) => json!({ "error": { "kind": e.kind.name(), "message": e.message } }),
        Err(panic) => {
            let why = panic.downcast_ref::<String>().cloned().or(panic.downcast_ref::<&str>().map(|s| s.to_string()));
            note(format!("crashed: {why:?}"));
            json!({ "error": { "kind": "other", "message": "Something went wrong inside the app. Share the log so it can be fixed." } })
        }
    };
    CString::new(answer.to_string()).unwrap_or_default().into_raw()
}

/// Stops the request that's running, if it can be stopped.
#[unsafe(no_mangle)]
pub extern "C" fn loadin_cancel() {
    if let Ok(current) = CANCEL.lock()
        && let Some(flag) = &*current
    {
        flag.store(true, Ordering::Relaxed);
    }
}

/// # Safety
/// `text` came from `loadin_run`, and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn loadin_free(text: *mut c_char) {
    if !text.is_null() {
        // SAFETY: made by `into_raw` above.
        drop(unsafe { CString::from_raw(text) });
    }
}

fn run(request: Request, reporter: Reporter) -> Result<Value> {
    let report: Report = Arc::new(move |step| reporter.send(&describe(&step)));
    let job = |phone: PhoneAt, report: Report| -> Result<Job<Wire>> {
        let pairing = std::fs::read(&phone.pairing)
            .map_err(|_| Trouble::new(trouble::Kind::Pairing, "This app isn't paired with your iPhone yet."))?;
        let way = Way { address: IpAddr::V4(link::ADDRESS), ports: phone.ports, pairing };
        let places = Places { work: phone.work, backups: phone.backups };
        Ok(Job::new(Wire::new(way), places, cancellable(), report))
    };
    match request {
        Request::Inspect { path, name, cover } => inspect(&path, &name, &cover),
        Request::Pair { name, save } => {
            let cancel = cancellable();
            let report = move |event| reporter.send(&match event {
                Event::Ready { code, service, port, txt } => {
                    let txt: HashMap<String, String> = txt.into_iter().collect();
                    json!({ "event": "ready", "code": code, "service": service, "port": port, "txt": txt })
                }
                Event::Connected => json!({ "event": "connected" }),
                Event::WrongCode => json!({ "event": "wrong_code" }),
            });
            runtime().block_on(wait::pair(&name, &save, &cancel, &report))?;
            Ok(Value::Null)
        }
        Request::Check { phone } => {
            runtime().block_on(job(phone, report)?.check())?;
            Ok(Value::Null)
        }
        Request::Add { phone, songs } => {
            let items = number_covers(songs)?;
            let outcome = runtime().block_on(job(phone, report)?.add(&items, true))?;
            Ok(describe_outcome(&outcome))
        }
        Request::Restore { phone, backup } => {
            let outcome = runtime().block_on(job(phone, report)?.restore(&backup, true))?;
            Ok(describe_outcome(&outcome))
        }
        Request::Restart { phone } => {
            runtime().block_on(job(phone, report)?.restart())?;
            Ok(Value::Null)
        }
        Request::Log { path } => {
            trouble::log_to(&path);
            Ok(Value::Null)
        }
        Request::Note { line } => {
            note(line);
            Ok(Value::Null)
        }
        Request::Recent => Ok(trouble::recent().into()),
    }
}

fn inspect(path: &std::path::Path, name: &str, cover: &std::path::Path) -> Result<Value> {
    let found = tags::inspect(path, name).map_err(Trouble::other)?;
    if let Some(picture) = &found.cover {
        std::fs::write(cover, picture)?;
    }
    Ok(json!({
        "song": found.song,
        "convert": found.convert.map(|how| how.name()),
        "label": found.label,
        "has_cover": found.cover.is_some(),
        "has_artist": found.has_artist,
        "has_album": found.has_album,
    }))
}

/// Songs with the same picture share it, so it's copied once.
fn number_covers(songs: Vec<ToAdd>) -> Result<Vec<Item>> {
    let mut known: HashMap<Vec<u8>, usize> = HashMap::new();
    songs
        .into_iter()
        .map(|ToAdd { mut song, audio, cover }| {
            song.cover = match &cover {
                Some(file) => {
                    let next = known.len();
                    Some(*known.entry(Sha1::digest(std::fs::read(file)?).to_vec()).or_insert(next))
                }
                None => None,
            };
            song.file_size = std::fs::metadata(&audio)?.len() as i64;
            Ok(Item { song, audio, cover })
        })
        .collect()
}

fn describe(step: &Step) -> Value {
    match step {
        Step::Connecting => json!({ "step": "connecting" }),
        Step::Reading => json!({ "step": "reading" }),
        Step::Copying { index, count, song, done } => {
            json!({ "step": "copying", "index": index, "count": count, "song": song, "done": done })
        }
        Step::Adding => json!({ "step": "adding" }),
        Step::Saving => json!({ "step": "saving" }),
        Step::Swapping => json!({ "step": "swapping" }),
        Step::Restarting => json!({ "step": "restarting" }),
    }
}

fn describe_outcome(outcome: &Outcome) -> Value {
    json!({ "added": outcome.added, "already_there": outcome.already_there, "restarting": outcome.restarting })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(request: Value) -> Value {
        let request = CString::new(request.to_string()).unwrap();
        // SAFETY: as documented.
        unsafe {
            let answer = loadin_run(request.as_ptr(), None, std::ptr::null_mut());
            let value = serde_json::from_str(CStr::from_ptr(answer).to_str().unwrap()).unwrap();
            loadin_free(answer);
            value
        }
    }

    #[test]
    fn inspects_a_song_and_takes_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let cover = dir.path().join("cover.jpg");
        let audio = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/audio/full.mp3");
        let answer = ask(json!({ "do": "inspect", "path": audio, "name": "full.mp3", "cover": cover }));
        let ok = &answer["ok"];
        assert_eq!((&ok["song"]["title"], &ok["has_cover"], &ok["convert"]), (&json!("Late Night"), &json!(true), &Value::Null));
        assert!(cover.exists());

        // What comes out goes back in. Two songs with one picture share it.
        let add = |cover: Option<&PathBuf>| ToAdd { song: serde_json::from_value(ok["song"].clone()).unwrap(), audio: audio.into(), cover: cover.cloned() };
        let items = number_covers(vec![add(Some(&cover)), add(None), add(Some(&cover))]).unwrap();
        assert_eq!(items.iter().map(|i| i.song.cover).collect::<Vec<_>>(), [Some(0), None, Some(0)]);
        assert_eq!(items[0].song.file_size, 17610);
    }

    #[test]
    fn trouble_comes_back_as_an_answer() {
        assert_eq!(ask(json!({ "do": "dance" }))["error"]["kind"], "other");
        let answer = ask(json!({ "do": "check", "pairing": "/nowhere", "ports": [1234] }));
        assert_eq!(answer["error"]["kind"], "pairing", "{answer}");
        ask(json!({ "do": "note", "line": "hello from the app" }));
        assert!(ask(json!({ "do": "recent" }))["ok"].as_str().unwrap().contains("hello from the app"));
    }
}
