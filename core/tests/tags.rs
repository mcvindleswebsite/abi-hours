use loadin_core::tags::{Conversion, Inspected, inspect};
use std::path::Path;

fn read(name: &str) -> Inspected {
    read_as(name, name)
}
fn read_as(file: &str, name: &str) -> Inspected {
    inspect(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/audio").join(file), name).unwrap()
}

/// `(format, kind, rate, kbps, extension)`
fn encoding(found: &Inspected) -> (i64, i64, i64, i64, &str) {
    let song = &found.song;
    (song.audio_format, song.kind_id, song.sample_rate, song.bit_rate, &song.extension)
}

#[test]
fn reads_every_tag() {
    let found = read("full.mp3");
    let song = &found.song;
    assert_eq!(
        (song.title.as_str(), song.artist.as_str(), song.album.as_str(), song.album_artist.as_str()),
        ("Late Night", "Vindle", "Tapes", "Vindle & Co")
    );
    assert_eq!((song.genre.as_str(), song.composer.as_str(), song.lyrics.as_str()), ("Hip-Hop", "M. Vindle", "Hello there"));
    assert_eq!((song.year, song.track, song.track_count, song.disc, song.disc_count), (2025, 3, 9, 1, 2));
    assert!(song.explicit && !song.compilation && found.has_artist && found.has_album);
    let cover = image::load_from_memory(&found.cover.unwrap()).unwrap();
    assert_eq!((cover.width(), cover.height()), (64, 64));
    assert_eq!(song.file_size, 17610);
}

#[test]
fn knows_how_each_file_is_encoded() {
    let none = |name: &str| {
        let found = read(name);
        assert_eq!(found.convert, None, "{name}");
        found
    };
    assert_eq!(encoding(&none("full.mp3")), (301, 42, 44100, 128, "mp3"));
    assert_eq!(encoding(&none("mpeg2.mp3")), (302, 42, 22050, 64, "mp3"));
    assert_eq!(encoding(&none("alac.m4a")), (601, 26, 44100, 1411, "m4a"));
    assert_eq!(encoding(&none("alac24.m4a")), (601, 26, 96000, 4608, "m4a"));
    assert_eq!(encoding(&none("flac.flac")), (602, 0, 48000, 1536, "flac"));
    assert_eq!(encoding(&none("pcm.wav")), (701, 45, 8000, 128, "wav"));
    assert_eq!(encoding(&none("pcm.aiff")), (701, 44, 8000, 128, "aif"));
    let aac = none("aac.m4a");
    assert_eq!((aac.song.audio_format, aac.song.kind_id, aac.song.sample_rate), (502, 12, 44100));
    assert!(aac.cover.is_some() && aac.song.compilation);
    assert_eq!(aac.song.album_artist, "Various Artists");

    assert_eq!(none("alac24.m4a").label, "Apple Lossless, 24-bit 96 kHz");
    assert_eq!(none("full.mp3").label, "MP3, 128 kbps");
}

#[test]
fn measures_length_by_the_sound_itself() {
    // One second, give or take an MP3 frame or two, also without a header that says so.
    for name in ["full.mp3", "mpeg2.mp3", "vbr_no_header.mp3", "aac.m4a", "alac.m4a"] {
        let song = read(name).song;
        assert!((1000..=1110).contains(&song.duration_ms), "{name}: {} ms", song.duration_ms);
        let ms = song.samples * 1000 / song.sample_rate;
        assert!((ms - song.duration_ms).abs() <= 1, "{name}: {} samples", song.samples);
    }
}

#[test]
fn says_what_to_convert() {
    for (name, how) in [
        ("opus.opus", Conversion::Lossy),
        ("float.wav", Conversion::Lossless),
        ("adts.aac", Conversion::Repack),
        ("fragmented.m4a", Conversion::Repack),
        ("video.mp4", Conversion::Repack),
    ] {
        assert_eq!(read(name).convert, Some(how), "{name}");
    }
    // The tags survive the conversion, because they're read from the original.
    let opus = read("opus.opus").song;
    assert_eq!((opus.title.as_str(), opus.artist.as_str()), ("Late Night", "Vindle"));
}

#[test]
fn goes_by_whats_inside_not_the_name() {
    assert_eq!(read_as("full.mp3", "song.wav").song.extension, "mp3");
    assert_eq!(read_as("aac.m4a", "song.mp3").song.extension, "m4a");
}

#[test]
fn fills_in_what_the_tags_dont_say() {
    let found = read_as("pcm.wav", "02 Frank Ocean - Nights (cover).wav");
    let song = found.song;
    assert_eq!((song.artist.as_str(), song.title.as_str(), song.track), ("Frank Ocean", "Nights (cover)", 2));
    assert_eq!(song.album, "Nights (cover) - Single");
    let found = read_as("pcm.wav", "beat v3 FINAL.wav");
    assert_eq!((found.song.title.as_str(), found.song.artist.as_str(), found.has_artist), ("beat v3 FINAL", "Unknown Artist", false));
}

#[test]
fn says_when_a_file_isnt_a_song() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.mp3");
    std::fs::write(&path, b"").unwrap();
    assert!(inspect(&path, "a.mp3").err().unwrap().contains("empty"));
    std::fs::write(&path, b"just some text, really").unwrap();
    assert!(inspect(&path, "a.mp3").err().unwrap().contains("damaged"));
    // iOS gets a try at what this app doesn't know, and will say no.
    let path = dir.path().join("a.txt");
    std::fs::write(&path, b"just some text, really").unwrap();
    assert_eq!(inspect(&path, "a.txt").unwrap().convert, Some(Conversion::Lossy));
}
