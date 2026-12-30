//! Reads a song file: what's playing, how it's encoded, and its cover.
//!
//! Music plays MP3, AAC, Apple Lossless, FLAC, WAV and AIFF files as they are. Anything else is
//! reported with the way to convert it, which the app does with iOS's own converters.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::iff::aiff::{AiffCompressionType, AiffFile};
use lofty::iff::wav::{WavFile, WavFormat};
use lofty::mp4::{AudioObjectType, Mp4Codec, Mp4File};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag, TagType};

use crate::library::Song;

/// How to make a playable file of one that isn't.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    /// The sound is fine, only its wrapping isn't: a video, say, or a streaming file.
    Repack,
    /// To Apple Lossless, so that nothing is lost.
    Lossless,
    /// To AAC.
    Lossy,
}

impl Conversion {
    pub fn name(self) -> &'static str {
        match self {
            Self::Repack => "repack",
            Self::Lossless => "lossless",
            Self::Lossy => "lossy",
        }
    }
}

pub struct Inspected {
    pub song: Song,
    /// `None` if the file can be used as it is.
    pub convert: Option<Conversion>,
    /// `MP3, 320 kbps`
    pub label: String,
    /// The cover, as a JPEG.
    pub cover: Option<Vec<u8>>,
    /// Whether the file said who the artist is, and what album this is from.
    pub has_artist: bool,
    pub has_album: bool,
}

pub const UNKNOWN_ARTIST: &str = "Unknown Artist";

/// Reads a file. `name` is what the file was called when it was picked.
pub fn inspect(path: &Path, name: &str) -> Result<Inspected, String> {
    let (stem, _) = split_extension(name);
    let size = std::fs::metadata(path).map_err(|e| format!("The file couldn't be opened ({e})."))?.len();
    if size == 0 {
        return Err("The file is empty. If it's in iCloud Drive, open it in Files first so it downloads.".into());
    }
    let kind = Probe::open(path)
        .ok()
        .and_then(|probe| {
            let probe = probe.options(ParseOptions::new().max_junk_bytes(1 << 20));
            // By what's inside: extensions lie.
            probe.guess_file_type().ok()
        })
        .and_then(|probe| probe.file_type());

    let mut found = Inspected {
        song: Song { file_size: size as i64, ..Song::default() },
        convert: None,
        label: String::new(),
        cover: None,
        has_artist: false,
        has_album: false,
    };
    let format = match kind {
        Some(kind) => Format::read(path, kind)?,
        None => Format::unknown(path),
    };
    format.fill(&mut found);

    let tags = kind
        .and_then(|kind| {
            let options = ParseOptions::new().read_properties(false);
            let file = BufReader::new(File::open(path).ok()?);
            Probe::with_file_type(file, kind).options(options).read().ok()
        })
        .map(|file| file.tags().to_vec())
        .unwrap_or_default();
    read_tags(&tags, &mut found);
    fill_gaps(stem, &mut found);
    Ok(found)
}

// ---- encoding

#[derive(Default)]
struct Format {
    convert: Option<Conversion>,
    name: &'static str,
    extension: &'static str,
    audio_format: i64,
    kind_id: i64,
    duration_ms: i64,
    samples: i64,
    sample_rate: i64,
    /// In kbit/s.
    bit_rate: i64,
    bit_depth: i64,
}

impl Format {
    /// iOS might still know what to do with it.
    fn unknown(path: &Path) -> Self {
        Self {
            convert: Some(if has_video(path) { Conversion::Repack } else { Conversion::Lossy }),
            name: "Other",
            ..Self::default()
        }
    }

    fn read(path: &Path, kind: FileType) -> Result<Self, String> {
        let damaged = |e: lofty::error::FileParseError| format!("The file looks damaged ({e}).");
        let options = ParseOptions::new().read_tags(false).max_junk_bytes(1 << 20);
        let mut file = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
        let convert = |name, conversion| Self { convert: Some(conversion), name, ..Self::default() };

        Ok(match kind {
            FileType::Mpeg => {
                let frames = mpeg_frames(&mut file).ok().flatten();
                let Some(frames) = frames else {
                    return Err("The file looks damaged: there's no MP3 audio in it.".into());
                };
                if frames.layer != 3 {
                    return Ok(convert("MPEG audio", Conversion::Lossy));
                }
                let samples = frames.count * frames.samples;
                let ms = samples * 1000 / frames.sample_rate;
                Self {
                    name: "MP3",
                    extension: "mp3",
                    // MPEG-1, 2 and 2.5.
                    audio_format: 300 + frames.version,
                    kind_id: 42,
                    duration_ms: ms,
                    samples,
                    sample_rate: frames.sample_rate,
                    bit_rate: frames.bytes * 8 / ms.max(1),
                    ..Self::default()
                }
            }
            FileType::Mp4 => {
                let read = Mp4File::read_from(&mut file, options).map_err(damaged)?;
                let info = read.properties();
                if info.is_drm_protected() {
                    return Err("This song is copy-protected, so it can only be played by the store it came from.".into());
                }
                if has_video(path) || is_fragmented(path) {
                    return Ok(convert("MP4", Conversion::Repack));
                }
                let (name, audio_format, kind_id) = match (info.codec(), info.audio_object_type()) {
                    (Some(Mp4Codec::ALAC), _) => ("Apple Lossless", 601, 26),
                    (Some(Mp4Codec::AAC), object) => ("AAC", match object {
                        Some(AudioObjectType::SpectralBandReplication) => 508,
                        Some(AudioObjectType::ParametricStereo) => 509,
                        Some(AudioObjectType::UnifiedSpeechAudioCoding) => 1001,
                        None | Some(AudioObjectType::AacLowComplexity | AudioObjectType::NULL) => 502,
                        Some(_) => return Ok(convert("AAC", Conversion::Lossy)),
                    }, 12),
                    (Some(Mp4Codec::FLAC), _) => return Ok(convert("FLAC", Conversion::Lossless)),
                    _ => return Ok(convert("MP4", Conversion::Lossy)),
                };
                let sample_rate = i64::from(info.sample_rate().unwrap_or(44_100));
                let depth = i64::from(info.bit_depth().unwrap_or(16));
                let ms = info.duration().as_millis() as i64;
                Self {
                    name,
                    extension: "m4a",
                    audio_format,
                    kind_id,
                    duration_ms: ms,
                    samples: (info.duration().as_secs_f64() * sample_rate as f64).round() as i64,
                    sample_rate,
                    bit_rate: if audio_format == 601 {
                        // Apple gives the rate of the uncompressed sound.
                        sample_rate * depth * i64::from(info.channels().unwrap_or(2)) / 1000
                    } else {
                        info.audio_bitrate().unwrap_or(0).into()
                    },
                    bit_depth: if audio_format == 601 { depth } else { 0 },
                    ..Self::default()
                }
            }
            FileType::Flac => {
                let read = lofty::flac::FlacFile::read_from(&mut file, options).map_err(damaged)?;
                let info = read.properties();
                Self::uncompressed("FLAC", "flac", 602, 0, info.duration(), info.sample_rate(), info.bit_depth().into(), info.channels().into())
            }
            FileType::Wav => {
                let read = WavFile::read_from(&mut file, options).map_err(damaged)?;
                let info = read.properties();
                match info.format() {
                    WavFormat::PCM => Self::uncompressed("WAV", "wav", 701, 45, info.duration(), info.sample_rate(), info.bit_depth().into(), info.channels().into()),
                    // What studio software exports. Apple Lossless holds all that can be heard of it.
                    WavFormat::IEEE_FLOAT => convert("WAV", Conversion::Lossless),
                    WavFormat::Other(_) => convert("WAV", Conversion::Lossy),
                }
            }
            FileType::Aiff => {
                let read = AiffFile::read_from(&mut file, options).map_err(damaged)?;
                let info = read.properties();
                match info.compression_type() {
                    None | Some(AiffCompressionType::None | AiffCompressionType::sowt) => {
                        Self::uncompressed("AIFF", "aif", 701, 44, info.duration(), info.sample_rate(), info.sample_size().into(), info.channels().into())
                    }
                    Some(AiffCompressionType::fl32 | AiffCompressionType::FL32 | AiffCompressionType::fl64) => {
                        convert("AIFF", Conversion::Lossless)
                    }
                    Some(_) => convert("AIFF", Conversion::Lossy),
                }
            }
            FileType::Aac => convert("AAC", Conversion::Repack),
            FileType::Opus => convert("Opus", Conversion::Lossy),
            FileType::Vorbis => convert("Ogg", Conversion::Lossy),
            FileType::Speex => convert("Speex", Conversion::Lossy),
            FileType::Ape => convert("Monkey's Audio", Conversion::Lossless),
            FileType::WavPack => convert("WavPack", Conversion::Lossless),
            _ => convert("Other", Conversion::Lossy),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn uncompressed(
        name: &'static str,
        extension: &'static str,
        audio_format: i64,
        kind_id: i64,
        duration: std::time::Duration,
        sample_rate: u32,
        bit_depth: i64,
        channels: i64,
    ) -> Self {
        let sample_rate = i64::from(sample_rate);
        Self {
            name,
            extension,
            audio_format,
            kind_id,
            duration_ms: duration.as_millis() as i64,
            samples: (duration.as_secs_f64() * sample_rate as f64).round() as i64,
            sample_rate,
            bit_rate: sample_rate * bit_depth * channels / 1000,
            bit_depth,
            ..Self::default()
        }
    }

    fn fill(&self, found: &mut Inspected) {
        found.convert = self.convert;
        found.label = match (self.convert, self.bit_depth, self.bit_rate) {
            (Some(_), ..) | (None, 0, 0) => self.name.to_string(),
            (None, 0, rate) => format!("{}, {rate} kbps", self.name),
            (None, depth, _) => {
                let rate = self.sample_rate as f64 / 1000.0;
                format!("{}, {depth}-bit {rate} kHz", self.name)
            }
        };
        let song = &mut found.song;
        song.extension = self.extension.to_string();
        song.audio_format = self.audio_format;
        song.kind_id = self.kind_id;
        song.duration_ms = self.duration_ms;
        song.samples = self.samples;
        song.sample_rate = self.sample_rate;
        song.bit_rate = self.bit_rate;
    }
}

/// What walking an MP3's frames finds.
#[derive(Debug, PartialEq)]
struct Frames {
    /// 1, 2 or 3 (which is MPEG-2.5).
    version: i64,
    layer: i64,
    sample_rate: i64,
    /// Samples in each frame.
    samples: i64,
    count: i64,
    bytes: i64,
}

/// Counts an MP3's frames. The headers that promise a length are often missing or wrong, and a wrong
/// length is what Music would show.
fn mpeg_frames(file: &mut (impl Read + Seek)) -> std::io::Result<Option<Frames>> {
    let mut data = vec![];
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut data)?;
    let mut at = 0;
    // Tags at the front, sometimes more than one.
    while data.len() >= at + 10 && &data[at..at + 3] == b"ID3" {
        let size = data[at + 6..at + 10].iter().fold(0usize, |n, b| n << 7 | usize::from(b & 0x7f));
        let footer = if data[at + 5] & 0x10 != 0 { 10 } else { 0 };
        at += 10 + size + footer;
    }
    let same = |a: &Header, b: &Header| (a.version, a.layer, a.sample_rate) == (b.version, b.layer, b.sample_rate);

    let mut found: Option<(Header, Frames)> = None;
    while at + 4 <= data.len() {
        let header = Header::parse(&data[at..]);
        let real = header.as_ref().is_some_and(|header| match &found {
            Some((first, _)) => same(first, header),
            // Sync marks also occur by chance: the first needs another one right behind it.
            None => {
                let next = at + header.length;
                next == data.len() || data.get(next..).and_then(Header::parse).is_some_and(|next| same(&next, header))
            }
        });
        let Some(header) = header.filter(|_| real) else {
            at += 1;
            continue;
        };
        let length = header.length;
        if found.is_none() {
            // The first frame can hold a table of contents instead of sound.
            let frame = &data[at..(at + length).min(data.len())];
            let is_table = [&b"Xing"[..], b"Info", b"VBRI"].iter().any(|mark| {
                frame[..frame.len().min(64)].windows(4).any(|four| four == *mark)
            });
            let frames = Frames {
                version: header.version,
                layer: header.layer,
                sample_rate: header.sample_rate,
                samples: header.samples,
                count: 0,
                bytes: 0,
            };
            found = Some((header, frames));
            if is_table {
                at += length;
                continue;
            }
        }
        if let Some((_, frames)) = &mut found {
            frames.count += 1;
            frames.bytes += length as i64;
        }
        at += length;
    }
    Ok(found.map(|(_, frames)| frames).filter(|frames| frames.count > 0))
}

struct Header {
    version: i64,
    layer: i64,
    sample_rate: i64,
    samples: i64,
    length: usize,
}

impl Header {
    fn parse(data: &[u8]) -> Option<Self> {
        let [a, b, c, _] = *data.first_chunk::<4>()?;
        if a != 0xff || b & 0xe0 != 0xe0 {
            return None;
        }
        let version = match b >> 3 & 3 {
            3 => 1,
            2 => 2,
            0 => 3,
            _ => return None,
        };
        let layer = match b >> 1 & 3 {
            3 => 1,
            2 => 2,
            1 => 3,
            _ => return None,
        };
        const RATES: [[i64; 15]; 5] = [
            [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
            [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
            [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
            [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
        ];
        let table = match (version, layer) {
            (1, 1) => 0,
            (1, 2) => 1,
            (1, _) => 2,
            (_, 1) => 3,
            _ => 4,
        };
        let bit_rate = *RATES[table].get(usize::from(c >> 4)).filter(|rate| **rate > 0)? * 1000;
        let sample_rate = [44_100, 48_000, 32_000].get(usize::from(c >> 2 & 3))? >> (version - 1);
        let padding = i64::from(c >> 1 & 1);
        let (samples, length) = match (layer, version) {
            (1, _) => (384, (12 * bit_rate / sample_rate + padding) * 4),
            (3, 2 | 3) => (576, 72 * bit_rate / sample_rate + padding),
            _ => (1152, 144 * bit_rate / sample_rate + padding),
        };
        Some(Self { version, layer, sample_rate, samples, length: length as usize })
    }
}

/// The boxes an MP4 file is made of, `(name, where its contents start, where it ends)`.
fn boxes(file: &mut File, from: u64, to: u64) -> Vec<([u8; 4], u64, u64)> {
    let mut found = vec![];
    let mut at = from;
    while at + 8 <= to && found.len() < 10_000 {
        let mut head = [0; 16];
        if file.seek(SeekFrom::Start(at)).is_err() || file.read_exact(&mut head[..8]).is_err() {
            break;
        }
        let name = [head[4], head[5], head[6], head[7]];
        let (start, size) = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            0 => (at + 8, to - at),
            1 => {
                if file.read_exact(&mut head[8..]).is_err() {
                    break;
                }
                let size = u64::from_be_bytes(head[8..].try_into().unwrap_or_default());
                (at + 16, size)
            }
            size => (at + 8, u64::from(size)),
        };
        let Some(end) = at.checked_add(size).filter(|end| *end >= start && *end <= to) else { break };
        found.push((name, start, end));
        at = end;
    }
    found
}

/// Whether this is a video, of which only the sound is wanted.
fn has_video(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else { return false };
    let size = file.metadata().map_or(0, |m| m.len());
    let mut within = |ranges: Vec<(u64, u64)>, name: &[u8; 4]| -> Vec<(u64, u64)> {
        ranges
            .into_iter()
            .flat_map(|(from, to)| boxes(&mut file, from, to))
            .filter(|(its, ..)| its == name)
            .map(|(_, start, end)| (start, end))
            .collect()
    };
    let mut handlers = vec![(0, size)];
    for name in [b"moov", b"trak", b"mdia", b"hdlr"] {
        handlers = within(handlers, name);
    }
    handlers.into_iter().any(|(start, _)| {
        let mut kind = [0; 4];
        file.seek(SeekFrom::Start(start + 8)).is_ok() && file.read_exact(&mut kind).is_ok() && &kind == b"vide"
    })
}

/// Whether the sound is in pieces, as in files saved from a stream. Those have no length of their
/// own, and Music isn't made for them.
fn is_fragmented(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else { return false };
    let size = file.metadata().map_or(0, |m| m.len());
    boxes(&mut file, 0, size).iter().any(|(name, ..)| name == b"moof")
}

// ---- tags

fn read_tags(tags: &[Tag], found: &mut Inspected) {
    // The oldest kind only holds 30 letters, so it goes last.
    let mut tags: Vec<&Tag> = tags.iter().collect();
    tags.sort_by_key(|tag| tag.tag_type() == TagType::Id3v1);
    let text = |key: ItemKey| -> String {
        tags.iter().find_map(|tag| tag.get_string(key).map(clean).filter(|t| !t.is_empty())).unwrap_or_default()
    };
    let number = |get: fn(&Tag) -> Option<u32>| -> i64 {
        tags.iter().find_map(|tag| get(tag).filter(|n| (1..=9999).contains(n))).unwrap_or(0).into()
    };

    let song = &mut found.song;
    song.title = text(ItemKey::TrackTitle);
    // Several artists come as several values, which Music shows with "&".
    song.artist = tags
        .iter()
        .map(|tag| tag.get_strings(ItemKey::TrackArtist).map(clean).filter(|t| !t.is_empty()).collect::<Vec<_>>())
        .find(|artists| !artists.is_empty())
        .map(join)
        .unwrap_or_default();
    song.album = text(ItemKey::AlbumTitle);
    song.album_artist = text(ItemKey::AlbumArtist);
    song.genre = tags.iter().find_map(|tag| tag.genre().map(|g| clean(&g)).filter(|g| !g.is_empty())).unwrap_or_default();
    song.composer = text(ItemKey::Composer);
    song.copyright = text(ItemKey::CopyrightMessage);
    song.lyrics = plain_lyrics(&[text(ItemKey::UnsyncLyrics), text(ItemKey::Lyrics)].into_iter().find(|l| !l.is_empty()).unwrap_or_default());
    song.track = number(|tag| tag.track());
    song.track_count = number(|tag| tag.track_total());
    song.disc = number(|tag| tag.disk());
    song.disc_count = number(|tag| tag.disk_total());
    song.year = [ItemKey::RecordingDate, ItemKey::Year, ItemKey::ReleaseDate, ItemKey::OriginalReleaseDate]
        .into_iter()
        .find_map(|key| text(key).get(..4)?.parse().ok().filter(|year| (1000..=9999).contains(year)))
        .unwrap_or(0);
    song.compilation = matches!(text(ItemKey::FlagCompilation).as_str(), "1" | "true" | "True");
    // 2 means "clean version".
    song.explicit = matches!(text(ItemKey::ParentalAdvisory).as_str(), "1" | "4");

    let pictures: Vec<_> = tags.iter().flat_map(|tag| tag.pictures()).collect();
    let front = pictures.iter().find(|p| p.pic_type() == PictureType::CoverFront);
    found.cover = front.or(pictures.first()).and_then(|picture| cover(picture.data()));
}

/// Trims, and drops characters that have no place in a name.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .trim()
        .trim_matches('\u{feff}')
        .to_string()
}

fn join(names: Vec<String>) -> String {
    match names.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [others @ .., last] => format!("{} & {last}", others.join(", ")),
    }
}

/// Lyrics with times (`[01:02.34]`) become plain ones.
fn plain_lyrics(lyrics: &str) -> String {
    let is_time = |tag: &str| tag.starts_with(|c: char| c.is_ascii_digit()) && tag.contains(':');
    let mut timed = false;
    let lines: Vec<&str> = lyrics
        .lines()
        .filter_map(|line| {
            let mut line = line.trim();
            while let Some((tag, rest)) = line.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
                if !is_time(tag) {
                    break;
                }
                timed = true;
                line = rest.trim();
            }
            // `[ar:Someone]` and the like, in lyrics that have times.
            let is_note = timed && line.starts_with('[') && line.ends_with(']') && line.contains(':');
            (!is_note).then_some(line)
        })
        .collect();
    lines.join("\n").trim().to_string()
}

/// Works out from the file's name what its tags don't say.
fn fill_gaps(stem: &str, found: &mut Inspected) {
    let song = &mut found.song;
    found.has_artist = !song.artist.is_empty();
    found.has_album = !song.album.is_empty();
    if song.title.is_empty() {
        let (track, rest) = split_track(stem);
        if song.track == 0 {
            song.track = track;
        }
        // "Artist - Title", unless the artist is known and this is something else.
        song.title = match rest.split_once(" - ") {
            Some((artist, title)) if song.artist.is_empty() && !artist.trim().is_empty() && !title.trim().is_empty() => {
                song.artist = artist.trim().to_string();
                found.has_artist = true;
                title.trim().to_string()
            }
            Some((artist, title)) if artist.trim().eq_ignore_ascii_case(&song.artist) && !title.trim().is_empty() => {
                title.trim().to_string()
            }
            _ => rest.to_string(),
        };
    }
    if song.title.is_empty() {
        song.title = "Untitled".into();
    }
    if song.artist.is_empty() {
        song.artist = if song.album_artist.is_empty() { UNKNOWN_ARTIST.into() } else { song.album_artist.clone() };
    }
    if song.album.is_empty() {
        song.album = single(&song.title);
    }
    if song.compilation && song.album_artist.is_empty() {
        song.album_artist = "Various Artists".into();
    }
}

/// What a song on its own is filed under, as on Apple Music.
pub fn single(title: &str) -> String {
    format!("{title} - Single")
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && extension.len() <= 5 && !extension.contains(' ') => (stem, extension),
        _ => (name, ""),
    }
}

/// `01 Title`, `1. Title` and `01 - Title` start with a track number. `7 rings` doesn't.
fn split_track(stem: &str) -> (i64, &str) {
    let stem = stem.trim();
    let digits = stem.len() - stem.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = &stem[digits..];
    let title = if let Some(title) = rest.strip_prefix(". ").or(rest.strip_prefix(" - ")).or(rest.strip_prefix("_")) {
        title
    } else if digits == 2 && stem.starts_with('0') && rest.starts_with(' ') {
        rest
    } else {
        return (0, stem);
    };
    match stem[..digits].parse() {
        Ok(track) if digits <= 3 && track > 0 && !title.trim().is_empty() => (track, title.trim()),
        _ => (0, stem),
    }
}

/// Bigger covers only take up room: Music shows them at most this wide.
const COVER_SIZE: u32 = 1200;

/// A cover as iOS keeps them: a colour JPEG. `None` if it isn't a picture.
pub fn cover(data: &[u8]) -> Option<Vec<u8>> {
    use image::{ColorType, ImageDecoder as _, ImageFormat, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType};
    let reader = ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
    let format = reader.format()?;
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let colour = decoder.color_type() == ColorType::Rgb8;
    let picture = image::DynamicImage::from_decoder(decoder).ok()?;
    if format == ImageFormat::Jpeg && colour && width.max(height) <= COVER_SIZE + 300 && data.len() <= 1_500_000 {
        return Some(data.to_vec());
    }
    let picture = if width.max(height) > COVER_SIZE {
        picture.resize(COVER_SIZE, COVER_SIZE, FilterType::Lanczos3)
    } else {
        picture
    };
    // See-through parts turn white, as on iOS.
    let rgba = picture.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (to, from) in rgb.pixels_mut().zip(rgba.pixels()) {
        let alpha = u32::from(from[3]);
        for i in 0..3 {
            to[i] = ((u32::from(from[i]) * alpha + 255 * (255 - alpha)) / 255) as u8;
        }
    }
    let mut jpeg = vec![];
    JpegEncoder::new_with_quality(&mut jpeg, 92).encode_image(&rgb).ok()?;
    Some(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_numbers_in_names() {
        assert_eq!(split_track("01 Intro"), (1, "Intro"));
        assert_eq!(split_track("3. Intro"), (3, "Intro"));
        assert_eq!(split_track("12 - Outro"), (12, "Outro"));
        assert_eq!(split_track("7 rings"), (0, "7 rings"));
        assert_eq!(split_track("99 Problems"), (0, "99 Problems"));
        assert_eq!(split_track("1999"), (0, "1999"));
        assert_eq!(split_track("2024. Demo"), (0, "2024. Demo"));
    }

    #[test]
    fn lyrics_lose_their_times() {
        assert_eq!(plain_lyrics("[ar:Someone]\n[00:01.00]One\n[00:02.00][00:09.00]Two\n"), "[ar:Someone]\nOne\nTwo");
        assert_eq!(plain_lyrics("[Verse 1]\nOne: two"), "[Verse 1]\nOne: two");
    }

    #[test]
    fn covers_become_colour_jpegs() {
        use image::{GrayImage, ImageFormat, RgbaImage};
        let encode = |picture: image::DynamicImage, format| {
            let mut out = std::io::Cursor::new(vec![]);
            picture.write_to(&mut out, format).unwrap();
            out.into_inner()
        };
        let clear = encode(RgbaImage::new(1600, 800).into(), ImageFormat::Png);
        let made = image::load_from_memory(&cover(&clear).unwrap()).unwrap().to_rgb8();
        assert_eq!((made.dimensions(), made.get_pixel(5, 5).0), ((1200, 600), [255, 255, 255]));

        let grey = encode(GrayImage::new(300, 300).into(), ImageFormat::Jpeg);
        let made = image::load_from_memory(&cover(&grey).unwrap()).unwrap();
        assert_eq!(made.color(), image::ColorType::Rgb8);

        let fine = encode(image::RgbImage::new(600, 600).into(), ImageFormat::Jpeg);
        assert_eq!(cover(&fine).unwrap(), fine);
        assert_eq!(cover(b"not a picture"), None);
    }
}
