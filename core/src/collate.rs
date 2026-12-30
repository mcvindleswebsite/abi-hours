//! How iOS sorts and groups names in the music library.
//!
//! Every name in the library has a row in `sort_map` with a `sort_key`: one byte for its letter in
//! the index, then the ICU collation key of the name. Artists, albums and genres also carry a
//! `grouping_key`, the first level of that key, and that is what iOS matches names by: a new
//! "FRANK OCEAN" joins "Frank Ocean" because their keys are equal.
//!
//! iOS computes both itself when it adds a song. This app writes the rows directly, so it has to
//! come up with the same keys. ICU ships with iOS, but the exact settings the library uses aren't
//! documented, so they are worked out from the library: try the plausible ones on names that are
//! already in it and keep the ones that reproduce the keys iOS wrote. If none do, names still get
//! put in the right place between their neighbours, only with a made-up key.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};

use rusqlite::Connection;
use unicode_normalization::{UnicodeNormalization as _, char::is_combining_mark};

/// A–Z are 0–25, digits and everything else 26, no name at all 27.
pub const SECTION_OTHER: i64 = 26;
pub const SECTION_NONE: i64 = 27;

/// The part of a name that counts for sorting: iOS skips leading punctuation.
pub fn trimmed(name: &str) -> &str {
    let start = name.trim_start_matches(|c: char| !c.is_alphanumeric());
    if start.is_empty() { name } else { start }
}

/// Case and accents don't count when names are compared.
pub fn fold(name: &str) -> String {
    name.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .trim()
        .to_string()
}

/// The letter a name is filed under.
pub fn section(name: &str) -> i64 {
    match fold(trimmed(name)).chars().next() {
        None => SECTION_NONE,
        Some(c @ 'a'..='z') => c as i64 - 'a' as i64,
        Some(_) => SECTION_OTHER,
    }
}

/// "The Weeknd" is filed under W.
pub fn without_article(name: &str) -> &str {
    for article in ["the ", "an ", "a "] {
        if let Some(head) = name.get(..article.len())
            && head.eq_ignore_ascii_case(article)
        {
            let rest = name[article.len()..].trim_start();
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    name
}

/// Makes the same keys iOS does.
pub struct Keys {
    icu: Collator,
    /// The byte iOS puts in front of a sort key, by section.
    section_bytes: HashMap<i64, u8>,
    /// Whether the key's closing zero is stored too.
    keeps_zero: bool,
    /// How many of the library's own names it reproduced, for the log.
    pub matched: (usize, usize),
}

impl Keys {
    /// Works out how this library makes its keys, or `None` if that can't be told.
    pub fn learn(db: &Connection) -> Option<Self> {
        let language: String = db
            .query_row(
                "SELECT value FROM _MLDatabaseProperties WHERE key = 'OrderingLanguage'",
                [],
                |row| row.get(0),
            )
            .unwrap_or_else(|_| "en".into());
        let samples = samples(db)?;
        // A handful of names proves little, but they'd all have to agree.
        if samples.len() < 5 {
            return None;
        }

        let mut best: Option<Self> = None;
        for locale in [language.as_str(), &language.replace('-', "_"), "en_US", "en", ""] {
            for settings in Settings::all() {
                let Some(icu) = Collator::open(locale, settings) else { continue };
                let found = Self::judge(icu, &samples);
                if best.as_ref().is_none_or(|b| found.matched.0 > b.matched.0) {
                    let perfect = found.matched.0 == found.matched.1;
                    best = Some(found);
                    if perfect {
                        return best;
                    }
                }
            }
        }
        best.filter(|keys| {
            let (matched, of) = keys.matched;
            if of < 20 { matched == of } else { matched * 10 >= of * 9 }
        })
    }

    fn judge(icu: Collator, samples: &[Sample]) -> Self {
        let mut section_votes: HashMap<i64, HashMap<u8, usize>> = HashMap::new();
        let (mut with_zero, mut without) = (0, 0);
        for sample in samples {
            let Some(key) = icu.key(trimmed(&sample.name)) else { continue };
            let stored = &sample.key[1..];
            if stored == key {
                with_zero += 1;
            } else if Some(stored) == key.strip_suffix(&[0]) {
                without += 1;
            } else {
                continue;
            }
            *section_votes
                .entry(sample.section)
                .or_default()
                .entry(sample.key[0])
                .or_default() += 1;
        }
        let mut section_bytes: HashMap<i64, u8> = section_votes
            .into_iter()
            .filter_map(|(section, votes)| {
                votes.into_iter().max_by_key(|(_, n)| *n).map(|(byte, _)| (section, byte))
            })
            .collect();
        // Letters no sample had follow from the others when the step between them is even.
        let steps: std::collections::HashSet<i64> =
            section_bytes.iter().map(|(section, byte)| *byte as i64 - section).collect();
        if let (1, Some(step)) = (steps.len(), steps.iter().next()) {
            for section in 0..=SECTION_NONE {
                if let Ok(byte) = u8::try_from(section + step) {
                    section_bytes.entry(section).or_insert(byte);
                }
            }
        }
        Self {
            icu,
            section_bytes,
            keeps_zero: with_zero > without,
            matched: (with_zero.max(without), samples.len()),
        }
    }

    pub fn sort_key(&self, name: &str) -> Option<Vec<u8>> {
        let mut key = vec![*self.section_bytes.get(&section(name))?];
        let body = self.icu.key(trimmed(name))?;
        key.extend_from_slice(if self.keeps_zero {
            &body
        } else {
            body.strip_suffix(&[0]).unwrap_or(&body)
        });
        Some(key)
    }

    /// The first level of the key: up to the byte that separates the levels.
    pub fn grouping_key(&self, name: &str) -> Option<Vec<u8>> {
        let body = self.icu.key(trimmed(name))?;
        let end = body.iter().position(|b| *b <= 1).unwrap_or(body.len());
        (end > 0).then(|| body[..end].to_vec())
    }
}

struct Sample {
    name: String,
    section: i64,
    key: Vec<u8>,
}

/// Names spread over the whole library. Only ones in Latin letters: how others are filed depends on
/// the language.
fn samples(db: &Connection) -> Option<Vec<Sample>> {
    let mut statement = db
        .prepare(
            "SELECT name, name_section, sort_key FROM sort_map
             WHERE length(sort_key) > 2 AND name_section BETWEEN 0 AND 26 ORDER BY name_order",
        )
        .ok()?;
    let all: Vec<Sample> = statement
        .query_map([], |row| {
            Ok(Sample { name: row.get(0)?, section: row.get(1)?, key: row.get(2)? })
        })
        .ok()?
        .filter_map(Result::ok)
        .filter(|s| s.name.is_ascii() && section(&s.name) == s.section)
        .collect();
    let step = (all.len() / 300).max(1);
    Some(all.into_iter().step_by(step).collect())
}

/// A key that sorts after `low` and before `high`, for when the real one can't be computed.
pub fn key_between(low: Option<&[u8]>, high: Option<&[u8]>) -> Vec<u8> {
    let low = low.unwrap_or(&[]);
    for tail in [&[0x80][..], &[0x01], &[0x00, 0x80], &[0x00, 0x01], &[0x00]] {
        let candidate = [low, tail].concat();
        if high.is_none_or(|high| candidate.as_slice() < high) {
            return candidate;
        }
    }
    // Neighbours with the same key: sharing it keeps the order.
    low.to_vec()
}

// ---- ICU, which iOS ships as a system library

#[derive(Clone, Copy)]
struct Settings {
    strength: Option<c_int>,
    alternate: Option<c_int>,
    case_first: Option<c_int>,
    numeric: bool,
}

impl Settings {
    fn all() -> impl Iterator<Item = Self> {
        // The likeliest first: numbers compared by value, everything else as ICU has it.
        [true, false].into_iter().flat_map(|numeric| {
            [None, Some(1), Some(0), Some(3), Some(15)].into_iter().flat_map(move |strength| {
                [None, Some(20)].into_iter().flat_map(move |alternate| {
                    [None, Some(25), Some(24)].into_iter().map(move |case_first| Self {
                        strength,
                        alternate,
                        case_first,
                        numeric,
                    })
                })
            })
        })
    }
}

type Open = unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void;
type Close = unsafe extern "C" fn(*mut c_void);
type SetAttribute = unsafe extern "C" fn(*mut c_void, c_int, c_int, *mut c_int);
type GetSortKey = unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32;

#[derive(Clone, Copy)]
struct Icu {
    open: Open,
    close: Close,
    set_attribute: SetAttribute,
    get_sort_key: GetSortKey,
}

impl Icu {
    fn load() -> Option<Self> {
        static LOADED: std::sync::OnceLock<Option<Icu>> = std::sync::OnceLock::new();
        *LOADED.get_or_init(|| {
            // Apple's build has plain names; Linux ones, used by the tests, end in the version.
            if cfg!(target_vendor = "apple") {
                return Self::from(c"/usr/lib/libicucore.A.dylib", "");
            }
            (60..100).rev().find_map(|version| {
                let library = CString::new(format!("libicui18n.so.{version}")).ok()?;
                Self::from(&library, &format!("_{version}"))
            })
        })
    }

    fn from(library: &CStr, suffix: &str) -> Option<Self> {
        // SAFETY: a system library with a stable C interface; the signatures are ICU's.
        unsafe {
            let handle = libc::dlopen(library.as_ptr(), libc::RTLD_LAZY);
            if handle.is_null() {
                return None;
            }
            let symbol = |name: &str| {
                let name = CString::new(format!("{name}{suffix}")).ok()?;
                let address = libc::dlsym(handle, name.as_ptr());
                (!address.is_null()).then_some(address)
            };
            Some(Self {
                open: std::mem::transmute::<*mut c_void, Open>(symbol("ucol_open")?),
                close: std::mem::transmute::<*mut c_void, Close>(symbol("ucol_close")?),
                set_attribute: std::mem::transmute::<*mut c_void, SetAttribute>(symbol(
                    "ucol_setAttribute",
                )?),
                get_sort_key: std::mem::transmute::<*mut c_void, GetSortKey>(symbol(
                    "ucol_getSortKey",
                )?),
            })
        }
    }
}

struct Collator {
    icu: Icu,
    handle: *mut c_void,
}

impl Collator {
    fn open(locale: &str, settings: Settings) -> Option<Self> {
        let icu = Icu::load()?;
        let locale = CString::new(locale).ok()?;
        let mut status: c_int = 0;
        // SAFETY: a valid C string and out-pointer. ICU reports failure as a status above zero.
        let handle = unsafe { (icu.open)(locale.as_ptr(), &mut status) };
        if handle.is_null() {
            return None;
        }
        let collator = Self { icu, handle };
        if status > 0 {
            return None;
        }
        // ucol.h: alternate handling 1, case first 2, strength 5, numeric 7; on is 17.
        for (attribute, value) in [
            (1, settings.alternate),
            (2, settings.case_first),
            (5, settings.strength),
            (7, settings.numeric.then_some(17)),
        ] {
            if let Some(value) = value {
                // SAFETY: `handle` is the open collator.
                unsafe { (icu.set_attribute)(handle, attribute, value, &mut status) };
                if status > 0 {
                    return None;
                }
            }
        }
        Some(collator)
    }

    /// The collation key, closing zero included.
    fn key(&self, text: &str) -> Option<Vec<u8>> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut key = vec![0u8; text.len() * 8 + 64];
        loop {
            // SAFETY: both buffers are passed with their lengths.
            let length = unsafe {
                (self.icu.get_sort_key)(
                    self.handle,
                    text.as_ptr(),
                    text.len() as i32,
                    key.as_mut_ptr(),
                    key.len() as i32,
                )
            };
            match usize::try_from(length) {
                Ok(0) | Err(_) => return None,
                Ok(length) if length <= key.len() => {
                    key.truncate(length);
                    return Some(key);
                }
                Ok(length) => key.resize(length, 0),
            }
        }
    }
}

impl Drop for Collator {
    fn drop(&mut self) {
        // SAFETY: opened by `open`, closed once.
        unsafe { (self.icu.close)(self.handle) }
    }
}

/// Keys made the way iOS is documented to make them, for the test library.
#[doc(hidden)]
pub fn reference_key(name: &str) -> Vec<u8> {
    let icu = Collator::open(
        "en_US",
        Settings { strength: None, alternate: None, case_first: None, numeric: true },
    )
    .expect("the tests need ICU");
    let mut key = vec![section(name) as u8 + 1];
    let body = icu.key(trimmed(name)).unwrap();
    key.extend_from_slice(body.strip_suffix(&[0]).unwrap());
    key
}

#[doc(hidden)]
pub fn reference_grouping_key(name: &str) -> Vec<u8> {
    let key = reference_key(name);
    let end = key.iter().skip(1).position(|b| *b == 1).map_or(key.len(), |i| i + 1);
    key[1..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters() {
        assert_eq!(section("Frank Ocean"), 5);
        assert_eq!(section("éclair"), 4);
        assert_eq!(section("\"Heroes\""), 7);
        assert_eq!(section("21 Savage"), SECTION_OTHER);
        assert_eq!(section("日本"), SECTION_OTHER);
        assert_eq!(section(""), SECTION_NONE);
        assert_eq!(section("???"), SECTION_OTHER);
    }

    #[test]
    fn articles() {
        assert_eq!(without_article("The Weeknd"), "Weeknd");
        assert_eq!(without_article("A Tribe Called Quest"), "Tribe Called Quest");
        assert_eq!(without_article("Theo"), "Theo");
        assert_eq!(without_article("The"), "The");
        assert_eq!(without_article("Ä B"), "Ä B");
    }

    #[test]
    fn names_that_match() {
        assert_eq!(fold("BEYONCÉ"), fold("Beyonce"));
        assert_eq!(fold("ＦＲＡＮＫ"), fold("frank"));
        assert_ne!(fold("Frank Ocean"), fold("Frank"));
    }

    #[test]
    fn in_between() {
        let cases: [(&[u8], &[u8]); 5] =
            [(b"a", b"b"), (b"a", b"a\x02"), (b"a", b"a\x01"), (b"a", b"a\x00\x05"), (b"", b"\x01")];
        for (low, high) in cases {
            let middle = key_between(Some(low), Some(high));
            assert!(low < middle.as_slice() && middle.as_slice() < high, "{low:?} {middle:?} {high:?}");
        }
        assert!(key_between(Some(b"z"), None) > b"z".to_vec());
        assert_eq!(key_between(Some(b"a"), Some(b"a")), b"a");
    }

    fn library(names: &[&str], key: impl Fn(&str) -> Vec<u8>) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE _MLDatabaseProperties (key TEXT PRIMARY KEY, value TEXT);
             INSERT INTO _MLDatabaseProperties VALUES ('OrderingLanguage', 'en-US');
             CREATE TABLE sort_map (name TEXT UNIQUE, name_order INTEGER UNIQUE, name_section INTEGER, sort_key BLOB);",
        )
        .unwrap();
        for (i, name) in names.iter().enumerate() {
            db.execute(
                "INSERT INTO sort_map VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![name, i as i64 + 1, section(name), key(name)],
            )
            .unwrap();
        }
        db
    }

    const NAMES: [&str; 8] = [
        "Blonde", "Channel Orange", "Frank Ocean", "Igor", "Nights", "Skyte", "\"Track 10\"", "99 Problems",
    ];

    #[test]
    fn learns_the_librarys_own_keys() {
        let keys = Keys::learn(&library(&NAMES, reference_key)).unwrap();
        assert_eq!(keys.matched, (8, 8));
        // Names it never saw, a letter it never saw, and numbers by value.
        for name in ["Earfquake", "Zebra", "\"Track 2\"", "Beyoncé"] {
            assert_eq!(keys.sort_key(name).unwrap(), reference_key(name), "{name}");
            assert_eq!(keys.grouping_key(name).unwrap(), reference_grouping_key(name), "{name}");
        }
        assert!(keys.sort_key("Track 2") < keys.sort_key("Track 10"));
        assert_eq!(keys.grouping_key("FRANK OCEAN"), keys.grouping_key("Frank Ocean"));
    }

    #[test]
    fn learns_other_settings_too() {
        // No numbers by value, primary strength, closing zero kept, letters counted from 40.
        let icu = Collator::open(
            "en",
            Settings { strength: Some(0), alternate: None, case_first: None, numeric: false },
        )
        .unwrap();
        let make = |name: &str| {
            [&[section(name) as u8 + 40][..], &icu.key(trimmed(name)).unwrap()].concat()
        };
        let keys = Keys::learn(&library(&NAMES, make)).unwrap();
        assert_eq!(keys.sort_key("Earfquake 12").unwrap(), make("Earfquake 12"));
    }

    #[test]
    fn gives_up_on_keys_it_cant_explain() {
        assert!(Keys::learn(&library(&NAMES, |name| name.bytes().rev().collect())).is_none());
        assert!(Keys::learn(&library(&NAMES[..3], reference_key)).is_none());
    }
}
