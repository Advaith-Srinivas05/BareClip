use super::*;
use std::{path::PathBuf, process::Command};

fn folder() -> PathBuf {
    let folder = std::env::temp_dir()
        .join("bareclip-details-tests")
        .join(std::process::id().to_string());
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn ffmpeg(arguments: &[&str], output: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(arguments)
        .arg(output)
        .status()
        .expect("ffmpeg is on PATH");
    assert!(status.success(), "ffmpeg made {}", output.display());
}

/// A 3 second 320x180 30 fps video with sound and two chapters.
fn video_with_chapters(name: &str) -> PathBuf {
    let folder = folder();
    let chapters = folder.join(format!("{name}-chapters.txt"));
    std::fs::write(
        &chapters,
        ";FFMETADATA1\ntitle=Holiday\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=Arriving\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=3000\ntitle=Leaving\n",
    )
    .unwrap();
    let path = folder.join(format!("{name}.mp4"));
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=3",
            "-i",
            chapters.to_str().unwrap(),
            "-map_metadata",
            "2",
            "-map_chapters",
            "2",
            "-c:v",
            "libopenh264",
            "-c:a",
            "aac",
            "-ac",
            "2",
        ],
        &path,
    );
    path
}

/// How many packets each stream has, and how long they last, as FFmpeg counts them.
fn packet_counts(path: &Path) -> String {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-count_packets", "-show_entries"])
        .args([
            "stream=index,codec_name,nb_read_packets,duration_ts",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    // An MP4's chapter track is written afresh from the chapters, which are checked apart.
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.contains("bin_data"))
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

#[test]
fn a_videos_details_describe_its_picture_sound_and_chapters() {
    let path = video_with_chapters("details");
    let details = read_details(&path).unwrap();

    assert!(details.container.contains("MP4") || details.container.contains("QuickTime"));
    assert!((details.duration.as_seconds() - 3.0).abs() < 0.1);
    assert_eq!(details.size_bytes, std::fs::metadata(&path).unwrap().len());
    assert!(details.bit_rate.is_some());
    assert_eq!(details.chapters, 2);
    assert_eq!(details.subtitles, 0);
    assert_eq!(details.tag("title"), Some("Holiday"));
    match &details.streams[0] {
        StreamDetails::Picture {
            codec,
            width,
            height,
            frame_rate,
            variable_rate,
            bit_depth,
            ..
        } => {
            assert_eq!(codec, "h264");
            assert_eq!((*width, *height), (320, 180));
            assert!((frame_rate - 30.0).abs() < 0.01);
            assert!(!variable_rate);
            assert_eq!(*bit_depth, Some(8));
        }
        other => panic!("the picture comes first: {other:?}"),
    }
    match &details.streams[1] {
        StreamDetails::Sound {
            codec,
            channels,
            layout,
            sample_rate,
            ..
        } => {
            assert_eq!(codec, "aac");
            assert_eq!(*channels, 2);
            assert_eq!(layout.as_deref(), Some("stereo"));
            assert_eq!(*sample_rate, 48000);
        }
        other => panic!("then the sound: {other:?}"),
    }
}

#[test]
fn a_songs_details_list_its_tags_and_leave_out_its_cover() {
    let path = folder().join("song.mp3");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=duration=2",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=64x64:r=1:d=1",
            "-map",
            "0:a",
            "-map",
            "1:v",
            "-c:v",
            "png",
            "-disposition:v",
            "attached_pic",
            "-c:a",
            "libmp3lame",
            "-metadata",
            "artist=The Band",
            "-metadata",
            "title=A Song",
            "-metadata",
            "album=First",
        ],
        &path,
    );
    let details = read_details(&path).unwrap();
    assert_eq!(details.tag("artist"), Some("The Band"));
    assert_eq!(details.tag("title"), Some("A Song"));
    assert_eq!(details.tag("album"), Some("First"));
    assert_eq!(details.streams.len(), 1, "the cover isn't a picture stream");
    assert!(matches!(&details.streams[0], StreamDetails::Sound { codec, .. } if codec == "mp3"));
}

#[test]
fn a_recording_with_two_named_sound_tracks_lists_both() {
    let path = folder().join("recording.mkv");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=30:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=300:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=600:duration=1",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "libopenh264",
            "-c:a",
            "aac",
            "-metadata:s:a:0",
            "title=Game",
            "-metadata:s:a:1",
            "title=Microphone",
            "-metadata:s:a:1",
            "language=eng",
        ],
        &path,
    );
    let details = read_details(&path).unwrap();
    let names: Vec<(Option<String>, Option<String>)> = details
        .streams
        .iter()
        .filter_map(|stream| match stream {
            StreamDetails::Sound { name, language, .. } => Some((name.clone(), language.clone())),
            StreamDetails::Picture { .. } => None,
        })
        .collect();
    assert_eq!(
        names,
        [
            (Some("Game".to_owned()), None),
            (Some("Microphone".to_owned()), Some("eng".to_owned()))
        ]
    );
}

#[test]
fn rewritten_tags_read_back_and_every_stream_and_chapter_survives() {
    let source = video_with_chapters("rewrite");
    let copy = folder().join("rewrite-copy.mp4");
    let changes = TagChanges {
        artist: Some("Somebody".to_owned()),
        creation_time: Some("2025-09-14T01:35:00.000000Z".to_owned()),
    };
    let mut reported = Vec::new();
    write_with_tags(&source, &copy, &changes, &AtomicBool::new(false), |share| {
        reported.push(share);
    })
    .unwrap();

    let details = read_details(&copy).unwrap();
    assert_eq!(details.tag("artist"), Some("Somebody"));
    assert!(
        details
            .tag("creation_time")
            .is_some_and(|time| time.starts_with("2025-09-14T01:35:00")),
        "{:?}",
        details.tag("creation_time")
    );
    assert_eq!(details.tag("title"), Some("Holiday"), "other tags stay");
    assert_eq!(details.chapters, 2);
    assert_eq!(
        packet_counts(&copy),
        packet_counts(&source),
        "every packet copied"
    );
    assert_eq!(reported.last(), Some(&1.0));

    // Taking a tag away.
    let again = folder().join("rewrite-again.mp4");
    let removal = TagChanges {
        artist: Some(String::new()),
        creation_time: None,
    };
    write_with_tags(&copy, &again, &removal, &AtomicBool::new(false), |_| {}).unwrap();
    let details = read_details(&again).unwrap();
    assert_eq!(details.tag("artist"), None);
    assert!(details.tag("creation_time").is_some());
}

#[test]
fn matroska_keeps_its_creation_time() {
    let source = folder().join("tags.mkv");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=30:d=1",
            "-c:v",
            "libopenh264",
        ],
        &source,
    );
    let copy = folder().join("tags-copy.mkv");
    let changes = TagChanges {
        artist: Some("Somebody".to_owned()),
        creation_time: Some("2024-01-02T03:04:05.000000Z".to_owned()),
    };
    write_with_tags(&source, &copy, &changes, &AtomicBool::new(false), |_| {}).unwrap();
    let details = read_details(&copy).unwrap();
    assert_eq!(
        details.tag("artist").or(details.tag("ARTIST")),
        Some("Somebody")
    );
    assert!(
        details
            .tag("creation_time")
            .is_some_and(|time| time.starts_with("2024-01-02T03:04:05")),
        "{:?}",
        details.tags
    );
}

#[test]
fn a_cancelled_rewrite_leaves_nothing_and_the_original_untouched() {
    let source = video_with_chapters("cancelled");
    let before = std::fs::read(&source).unwrap();
    let copy = folder().join("cancelled-copy.mp4");
    let changes = TagChanges {
        artist: Some("Nobody".to_owned()),
        creation_time: None,
    };
    let result = write_with_tags(&source, &copy, &changes, &AtomicBool::new(true), |_| {});
    assert!(matches!(result, Err(MediaError::Cancelled)));
    assert!(!copy.exists(), "no copy is left");
    assert_eq!(std::fs::read(&source).unwrap(), before);
}

#[test]
fn only_kinds_of_file_whose_tags_ffmpeg_writes_can_be_changed() {
    let support = |name: &str| tag_support(Path::new(name));
    assert!(support("a.MP4").creation_time);
    assert!(support("a.mkv").artist);
    assert!(support("a.mp3").artist);
    assert!(!support("a.mp3").creation_time);
    for name in ["a.avi", "a.wmv", "a.flv", "a.wav", "a.ts", "a.mts"] {
        assert_eq!(
            support(name),
            TagSupport {
                artist: false,
                creation_time: false
            },
            "{name}"
        );
    }
}

/// A box, as an MP4 or MOV is made of.
fn atom(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, &body].concat()
}

fn handler(kind: &[u8; 4]) -> Vec<u8> {
    atom(b"hdlr", &[&[0; 8], kind, &[0; 13]])
}

/// Tags under full names, as phones write them, each with the number for its kind of value.
fn named_tags(tags: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let count = (tags.len() as u32).to_be_bytes();
    let keys: Vec<u8> = tags
        .iter()
        .flat_map(|(name, _, _)| atom(b"mdta", &[name.as_bytes()]))
        .collect();
    let values: Vec<u8> = (1_u32..)
        .zip(tags)
        .flat_map(|(place, (_, kind, value))| {
            let data = atom(b"data", &[&kind.to_be_bytes(), &[0; 4], value]);
            atom(&place.to_be_bytes(), &[&data])
        })
        .collect();
    atom(
        b"meta",
        &[
            &handler(b"mdta"),
            &atom(b"keys", &[&[0; 4], &count, &keys]),
            &atom(b"ilst", &[&values]),
        ],
    )
}

/// Words the way QuickTime keeps them.
fn words(kind: &[u8; 4], text: &str) -> Vec<u8> {
    let length = (text.len() as u16).to_be_bytes();
    atom(kind, &[&length, &[0x15, 0xc7], text.as_bytes()])
}

/// A second of sound or video with no tags of its own, whose header ends with `boxes`.
fn with_boxes(name: &str, boxes: &[u8]) -> PathBuf {
    let path = folder().join(name);
    let mut arguments = vec!["-f", "lavfi", "-i"];
    if name.ends_with(".m4a") {
        arguments.extend(["sine=duration=1", "-c:a", "aac"]);
    } else {
        arguments.extend(["testsrc2=s=160x90:r=30:d=1", "-c:v", "libopenh264"]);
    }
    arguments.extend(["-metadata", "creation_time=2024-01-02T03:04:05Z"]);
    ffmpeg(&arguments, &path);
    let mut bytes = std::fs::read(&path).unwrap();
    let at = bytes.windows(4).rposition(|kind| kind == b"moov").unwrap() - 4;
    let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(at + size as usize, bytes.len(), "the header is last");
    // FFmpeg's own tags, which are the last thing in it, make way.
    let user = bytes.windows(4).rposition(|kind| kind == b"udta").unwrap() - 4;
    bytes.truncate(user);
    bytes.extend(boxes);
    let size = (bytes.len() - at) as u32;
    bytes[at..at + 4].copy_from_slice(&size.to_be_bytes());
    std::fs::write(&path, bytes).unwrap();
    path
}

/// The file's own tags, without the ones named, in order.
fn tags_but(path: &Path, left_out: &[&str]) -> Vec<(String, String)> {
    let mut tags = read_details(path).unwrap().tags;
    tags.retain(|(key, _)| !left_out.contains(&key.as_str()));
    tags.sort();
    tags
}

fn artist(name: &str) -> TagChanges {
    TagChanges {
        artist: Some(name.to_owned()),
        creation_time: None,
    }
}

fn holds(path: &Path, bytes: &[u8]) -> bool {
    std::fs::read(path)
        .unwrap()
        .windows(bytes.len())
        .any(|held| held == bytes)
}

#[test]
fn tags_ffmpeg_has_no_place_for_survive_a_change() {
    for extension in ["mov", "mp4", "m4a"] {
        let source = folder().join(format!("named.{extension}"));
        let copy = folder().join(format!("named-copy.{extension}"));
        let mut arguments = vec!["-f", "lavfi", "-i", "sine=duration=1", "-c:a", "aac"];
        for tag in [
            "artist=Me",
            "title=Holiday",
            "com.apple.quicktime.make=Apple",
            "com.apple.quicktime.model=iPhone 15",
            "com.apple.quicktime.location.ISO6709=+12.5000+077.5000/",
            "com.apple.quicktime.creationdate=2024-01-02T08:34:05+0530",
            "com.android.version=14",
            "creation_time=2024-01-02T03:04:05Z",
        ] {
            arguments.extend(["-metadata", tag]);
        }
        arguments.extend(["-movflags", "use_metadata_tags"]);
        ffmpeg(&arguments, &source);

        let write = |changes: &TagChanges| {
            write_with_tags(&source, &copy, changes, &AtomicBool::new(false), |_| {}).unwrap();
        };
        write(&artist("Somebody"));
        assert_eq!(
            tags_but(&copy, &["artist"]),
            tags_but(&source, &["artist"]),
            "{extension}"
        );
        let details = read_details(&copy).unwrap();
        assert_eq!(details.tag("artist"), Some("Somebody"), "{extension}");
        assert_eq!(packet_counts(&copy), packet_counts(&source), "{extension}");

        write(&TagChanges {
            artist: Some(String::new()),
            creation_time: Some("2020-05-06T07:08:09.000000Z".to_owned()),
        });
        let changed = ["artist", "creation_time"];
        assert_eq!(
            tags_but(&copy, &changed),
            tags_but(&source, &changed),
            "{extension}"
        );
        let details = read_details(&copy).unwrap();
        assert_eq!(details.tag("artist"), None, "{extension}");
        assert_eq!(
            details.tag("creation_time"),
            Some("2020-05-06T07:08:09.000000Z"),
            "{extension}"
        );
    }
}

#[test]
fn a_phones_tags_are_kept_byte_for_byte() {
    let named = named_tags(&[
        ("com.android.version", 1, b"14"),
        // A slow motion video's speed is a number, and phones don't read it as words.
        ("com.android.capture.fps", 23, &240.0_f32.to_be_bytes()),
    ]);
    let place = words(b"\xa9xyz", "+12.5000+077.5000/");
    let user = atom(
        b"udta",
        &[
            &place,
            &words(b"\xa9mak", "Google"),
            &words(b"\xa9ART", "Old"),
        ],
    );
    let source = with_boxes("phone.mp4", &[&user[..], &named].concat());
    assert_eq!(read_details(&source).unwrap().tag("make"), Some("Google"));
    let copy = folder().join("phone-copy.mp4");
    write_with_tags(
        &source,
        &copy,
        &artist("New"),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert!(holds(&copy, &named));
    assert!(holds(&copy, &place), "phones look for the place here");
    let details = read_details(&copy).unwrap();
    assert_eq!(details.tag("artist"), Some("New"), "the old one is gone");
    assert_eq!(details.tag("make"), Some("Google"));
    assert!(
        holds(&copy, b"mdirappl"),
        "the artist is where Windows looks for it"
    );
}

#[test]
fn a_songs_volume_level_and_gapless_tags_survive_a_change() {
    let item = |kind: &[u8; 4], text: &str| {
        let data = atom(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], text.as_bytes()]);
        atom(kind, &[&data])
    };
    let spelled = |name: &str, text: &str| {
        let data = atom(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], text.as_bytes()]);
        atom(
            b"----",
            &[
                &atom(b"mean", &[&[0; 4], b"com.apple.iTunes"]),
                &atom(b"name", &[&[0; 4], name.as_bytes()]),
                &data,
            ],
        )
    };
    let gapless = spelled("iTunSMPB", " 00000000 00000840 0000037C");
    let level = spelled("replaygain_track_gain", "-3.1 dB");
    let list = atom(
        b"ilst",
        &[
            &item(b"\xa9nam", "A Song"),
            &item(b"\xa9ART", "Old"),
            &gapless,
            &level,
        ],
    );
    let meta = atom(b"meta", &[&[0; 4], &handler(b"mdir"), &list]);
    let source = with_boxes("song-tags.m4a", &atom(b"udta", &[&meta]));
    let copy = folder().join("song-tags-copy.m4a");
    write_with_tags(
        &source,
        &copy,
        &artist("New"),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert!(holds(&copy, &gapless) && holds(&copy, &level));
    assert_eq!(tags_but(&copy, &["artist"]), tags_but(&source, &["artist"]));
    assert_eq!(read_details(&copy).unwrap().tag("artist"), Some("New"));
}

#[test]
fn a_copy_that_would_lose_a_tag_is_refused_and_the_tag_named() {
    let source = with_boxes("lens.mov", &[]);
    // Tags on a track, which FFmpeg passes over without a word.
    let lens = named_tags(&[("com.apple.quicktime.camera.lens_model", 1, b"Back camera")]);
    let mut bytes = std::fs::read(&source).unwrap();
    bytes.extend(&lens);
    for kind in [b"moov", b"trak"] {
        let at = bytes.windows(4).rposition(|held| held == kind).unwrap() - 4;
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) + lens.len() as u32;
        bytes[at..at + 4].copy_from_slice(&size.to_be_bytes());
    }
    std::fs::write(&source, &bytes).unwrap();
    let copy = folder().join("lens-copy.mov");
    let refused = write_with_tags(
        &source,
        &copy,
        &artist("New"),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        refused,
        "Other details in it would be lost: com.apple.quicktime.camera.lens_model."
    );
    assert!(!copy.exists(), "no copy is left");
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
}

#[test]
fn a_tag_missing_or_changed_in_a_copy_is_noticed_on_the_file_and_its_streams() {
    let made = |name: &str, tags: &[&str]| {
        let path = folder().join(name);
        let mut arguments = vec!["-f", "lavfi", "-i", "sine=duration=1", "-c:a", "aac"];
        for tag in tags {
            arguments.extend(tag.split(' '));
        }
        ffmpeg(&arguments, &path);
        path
    };
    let source = made(
        "noticed.mkv",
        &[
            "-metadata title=One",
            "-metadata album=Same",
            "-metadata artist=Me",
            "-metadata:s:a:0 title=Mic",
            "-metadata:s:a:0 custom=yes",
        ],
    );
    let copy = made(
        "noticed-copy.mkv",
        &[
            "-metadata title=Two",
            "-metadata album=Same",
            "-metadata:s:a:0 title=Mic",
        ],
    );
    assert_eq!(
        lost_tags(&source, &copy, &TagChanges::default()).unwrap(),
        ["artist", "custom", "title"]
    );
    assert_eq!(
        lost_tags(&source, &copy, &artist("")).unwrap(),
        ["custom", "title"],
        "the one being changed doesn't count"
    );
    assert!(
        lost_tags(&source, &source, &TagChanges::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_header_that_doesnt_add_up_leaves_the_copy_as_ffmpeg_wrote_it() {
    let copy = with_boxes(
        "odd-copy.mp4",
        &atom(b"udta", &[&words(b"\xa9nam", "Kept")]),
    );
    let before = std::fs::read(&copy).unwrap();
    let source = folder().join("odd.mp4");
    for odd in [
        &b"moov"[..],
        &atom(b"moov", &[&[0, 0, 0, 200], b"udta"]),
        &atom(b"moov", &[&[0, 0, 0, 3], b"udta"]),
        &atom(b"moov", &[&atom(b"udta", &[&[9; 11]])]),
        &atom(b"moov", &[&atom(b"meta", &[&[0; 3]])]),
    ] {
        std::fs::write(&source, odd).unwrap();
        boxes::carry_tags(&source, &copy, &artist("New"), false).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), before, "{odd:?}");
        assert!(boxes::track_tags(&source).unwrap().is_empty());
    }
}
