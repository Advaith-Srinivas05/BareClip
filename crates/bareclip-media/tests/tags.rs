//! Tags whose words aren't UTF-8, as in many old files.

mod common;

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

use bareclip_media::{StreamDetails, TagChanges, probe, read_details, write_with_tags};
use common::output_dir;

/// "Café" as Windows wrote it before UTF-8.
const OLD: &[u8] = b"Caf\xe9";
/// What stands in for it until the file is made, because the command line only takes real text.
const STAND_IN: &[u8] = b"CafZ";
const SHOWN: &str = "Caf\u{fffd}";

fn holds(bytes: &[u8], wanted: &[u8]) -> usize {
    bytes
        .windows(wanted.len())
        .filter(|window| *window == wanted)
        .count()
}

/// Makes a file with the old "Café" wherever the arguments say "CafZ".
fn old_file(name: &str, arguments: &[&str]) -> PathBuf {
    let folder = output_dir().join(format!("tags-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("the folder can be made");
    let path = folder.join(name);
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "sine=sample_rate=48000:duration=1"])
        .args(arguments)
        .arg(&path)
        .status()
        .expect("ffmpeg is on PATH");
    assert!(status.success(), "{name}");
    let mut bytes = std::fs::read(&path).expect("it reads");
    let places: Vec<usize> = (0..bytes.len() - STAND_IN.len())
        .filter(|at| bytes[*at..].starts_with(STAND_IN))
        .collect();
    assert!(!places.is_empty(), "{name} has the words to replace");
    for at in places {
        bytes[at..at + OLD.len()].copy_from_slice(OLD);
    }
    std::fs::write(&path, bytes).expect("it writes");
    path
}

/// Text that breaks Rust's rules compares as unequal here rather than reading past its end.
fn is_shown(text: Option<&str>) -> bool {
    text.is_some_and(|text| {
        std::str::from_utf8(text.as_bytes()).is_ok() && text.as_bytes() == SHOWN.as_bytes()
    })
}

#[test]
fn old_tags_are_shown_with_the_bad_characters_replaced() {
    for name in ["old.wav", "old.avi", "old.mkv", "old.flac"] {
        let path = old_file(name, &["-metadata", "title=CafZ"]);

        let details = read_details(&path).expect("it opens");

        assert!(is_shown(details.tag("title")), "{name}");
    }
}

#[test]
fn an_old_track_name_and_language_are_shown_with_the_bad_characters_replaced() {
    let path = old_file(
        "track.mkv",
        &[
            "-metadata:s:a:0",
            "title=CafZ",
            "-metadata:s:a:0",
            "language=CafZ",
        ],
    );

    let info = probe(&path).expect("it opens");
    let details = read_details(&path).expect("it opens");

    assert!(is_shown(info.audio[0].title.as_deref()));
    assert!(is_shown(info.audio[0].language.as_deref()));
    let StreamDetails::Sound { name, language, .. } = &details.streams[0] else {
        panic!("it only has sound");
    };
    assert!(is_shown(name.as_deref()));
    assert!(is_shown(language.as_deref()));
}

/// A file with an old title, and an old name on its only chapter.
fn old_chapter(name: &str) -> PathBuf {
    let list = output_dir().join(format!("tags-{name}-{}.txt", std::process::id()));
    std::fs::write(
        &list,
        ";FFMETADATA1\ntitle=CafZ\nartist=CafZ\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\n\
         title=Part CafZ\n",
    )
    .expect("it writes");
    old_file(name, &["-i", list.to_str().unwrap(), "-map_metadata", "1"])
}

fn change_artist(source: &Path, copy: &Path) {
    let changes = TagChanges {
        artist: Some("Somebody".to_owned()),
        creation_time: None,
    };
    write_with_tags(source, copy, &changes, &AtomicBool::new(false), |_| {})
        .unwrap_or_else(|error| panic!("{}: {error}", source.display()));
}

#[test]
fn changing_one_tag_leaves_the_bytes_of_old_ones_alone() {
    for name in ["chapter.mkv", "chapter.m4a", "chapter.flac", "chapter.mp3"] {
        let source = old_chapter(name);
        let copy = source.with_file_name(format!("copy-{name}"));

        change_artist(&source, &copy);

        let details = read_details(&copy).expect("it opens");
        assert_eq!(details.tag("artist"), Some("Somebody"), "{name}");
        assert!(is_shown(details.tag("title")), "{name}");
        let (before, after) = (
            std::fs::read(&source).unwrap(),
            std::fs::read(&copy).unwrap(),
        );
        assert_eq!(
            holds(&after, b"Part Caf\xe9"),
            holds(&before, b"Part Caf\xe9"),
            "{name} keeps its chapter's name"
        );
        assert!(
            holds(&after, OLD) > holds(&after, b"Part Caf\xe9"),
            "{name}"
        );
        assert_eq!(holds(&after, "\u{fffd}".as_bytes()), 0, "{name}");
    }
}
