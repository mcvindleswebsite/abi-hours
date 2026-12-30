//! What went wrong, in a form the app can act on, and the log that helps to find out why.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;

/// What kind of trouble it is. The app offers a way out for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Nothing answers at the phone's own address: LocalDevVPN is off.
    Vpn,
    /// The phone turns every connection down: no Wi-Fi, or Developer Mode is off.
    Closed,
    /// The phone doesn't know this app's pairing (any more).
    Pairing,
    /// The connection dropped along the way. Trying again helps.
    Lost,
    /// The code typed into Settings was wrong.
    Code,
    /// Not enough storage.
    Space,
    /// The phone has to restart now, before anything else.
    Restart,
    /// The person pressed Cancel.
    Cancelled,
    /// Everything else, told in `message`.
    Other,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Vpn => "vpn",
            Self::Closed => "closed",
            Self::Pairing => "pairing",
            Self::Lost => "lost",
            Self::Code => "code",
            Self::Space => "space",
            Self::Restart => "restart",
            Self::Cancelled => "cancelled",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Trouble {
    pub kind: Kind,
    /// For the person.
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Trouble>;

impl Trouble {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    pub fn other(message: impl Into<String>) -> Self {
        Self::new(Kind::Other, message)
    }

    pub fn cancelled() -> Self {
        Self::new(Kind::Cancelled, "Cancelled. Nothing was changed.")
    }
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.kind.name())
    }
}
impl std::error::Error for Trouble {}

impl From<crate::library::Error> for Trouble {
    fn from(e: crate::library::Error) -> Self {
        Self::other(e.to_string())
    }
}
impl From<std::io::Error> for Trouble {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::StorageFull {
            return Self::new(Kind::Space, "Your iPhone is out of storage.");
        }
        Self::other(format!("A file couldn't be read or written ({e})."))
    }
}

struct Log {
    file: Option<std::fs::File>,
    recent: VecDeque<String>,
}

static LOG: Mutex<Log> = Mutex::new(Log { file: None, recent: VecDeque::new() });

/// Also writes the log to a file from now on, starting it over when it's grown long.
pub fn log_to(path: &Path) {
    let long = std::fs::metadata(path).is_ok_and(|m| m.len() > 500_000);
    let file = std::fs::OpenOptions::new().create(true).append(!long).write(true).truncate(long).open(path);
    if let Ok(mut log) = LOG.lock() {
        log.file = file.ok();
    }
}

/// Writes a line to the log. Never anything private: no song names, codes or keys.
pub fn note(line: impl AsRef<str>) {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (h, m, s) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    let line = format!("{h:02}:{m:02}:{s:02} {}", line.as_ref());
    #[cfg(test)]
    eprintln!("{line}");
    if let Ok(mut log) = LOG.lock() {
        if let Some(file) = &mut log.file {
            _ = writeln!(file, "{line}");
        }
        log.recent.push_back(line);
        if log.recent.len() > 400 {
            log.recent.pop_front();
        }
    }
}

/// The latest lines.
pub fn recent() -> String {
    LOG.lock().map(|log| log.recent.iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default()
}
