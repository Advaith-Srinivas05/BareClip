use super::*;
use crate::test_folders::test_folder;
use std::{path::PathBuf, process::Command};

fn folder() -> PathBuf {
    let folder = test_folder("bareclip-details-tests").join(std::process::id().to_string());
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

fn at(moment: &str) -> TagChanges {
    TagChanges {
        artist: None,
        creation_time: Some(moment.to_owned()),
    }
}

fn change(source: &Path, copy: &Path, changes: &TagChanges) -> Result<(), String> {
    write_with_tags(source, copy, changes, &AtomicBool::new(false), |_| {})
        .map_err(|error| error.to_string())
}

/// The boxes laid end to end in `bytes`: where each starts, its kind and what it holds.
fn boxes_in(bytes: &[u8]) -> Vec<(usize, [u8; 4], &[u8])> {
    let mut found = Vec::new();
    let mut from = 0;
    while from < bytes.len() {
        let size = u32::from_be_bytes(bytes[from..from + 4].try_into().unwrap()) as usize;
        let kind = bytes[from + 4..from + 8].try_into().unwrap();
        found.push((from, kind, &bytes[from + 8..from + size]));
        from += size;
    }
    found
}

fn kinds(bytes: &[u8]) -> Vec<String> {
    boxes_in(bytes)
        .iter()
        .map(|(_, kind, _)| String::from_utf8_lossy(kind).into_owned())
        .collect()
}

/// Adds bytes to the end of the last box of the innermost kind, which the others are around.
fn add_inside(bytes: &mut Vec<u8>, around: &[&[u8; 4]], extra: &[u8]) {
    let starts: Vec<usize> = around
        .iter()
        .map(|kind| bytes.windows(4).rposition(|held| held == *kind).unwrap() - 4)
        .collect();
    let size_at =
        |bytes: &[u8], at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    let inner = *starts.last().unwrap();
    let end = inner + size_at(bytes, inner) as usize;
    for start in starts {
        let size = size_at(bytes, start) + extra.len() as u32;
        bytes[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    bytes.splice(end..end, extra.iter().copied());
}

/// A hash of every packet of picture and sound, with its times, as FFmpeg reads them.
fn packet_hashes(path: &Path) -> String {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-map", "0:v?", "-map", "0:a?", "-c", "copy", "-f", "framemd5", "-",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

/// A second of video and sound made with more arguments.
fn short_video(name: &str, more: &[&str]) -> PathBuf {
    let path = folder().join(name);
    let mut arguments = vec!["-f", "lavfi", "-i", "testsrc2=s=160x90:r=30:d=1"];
    arguments.extend(["-f", "lavfi", "-i", "sine=duration=1"]);
    arguments.extend(["-c:v", "libopenh264", "-c:a", "aac"]);
    arguments.extend(["-metadata", "creation_time=2024-01-02T03:04:05Z"]);
    arguments.extend(more);
    ffmpeg(&arguments, &path);
    path
}

/// A video as a 360-degree camera might write it, holding boxes FFmpeg drops or never sees.
fn camera_video(name: &str) -> (PathBuf, Vec<Vec<u8>>) {
    let sphere = [
        atom(b"st3d", &[&[0; 4], &[0]]),
        atom(
            b"sv3d",
            &[
                &atom(b"svhd", &[&[0; 4], b"camera\0"]),
                &atom(
                    b"proj",
                    &[&atom(b"prhd", &[&[0; 16]]), &atom(b"equi", &[&[0; 20]])],
                ),
            ],
        ),
        // Dolby Vision, profile 8.4.
        atom(b"dvvC", &[&[1, 0, 0x10, 0x35, 0x40], &[0; 19]]),
    ]
    .concat();
    let lens = named_tags(&[("com.apple.quicktime.camera.lens_model", 1, b"Back camera")]);
    let track = atom(b"udta", &[&atom(b"tagc", &[b"a track's own"])]);
    let own = [
        atom(b"uuid", &[&[7; 16], b"in the header"]),
        atom(b"gps ", &[&[0; 8], b"places"]),
        words(b"\xa9mak", "Camera"),
    ];
    let path = with_boxes(
        name,
        &[&own[0][..], &own[1], &atom(b"udta", &[&own[2]])].concat(),
    );
    let mut bytes = std::fs::read(&path).unwrap();
    add_inside(
        &mut bytes,
        &[
            b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"avc1",
        ],
        &sphere,
    );
    add_inside(
        &mut bytes,
        &[b"moov", b"trak"],
        &[&lens[..], &track].concat(),
    );
    // The camera's own mark in place of FFmpeg's.
    let vendor = bytes.windows(4).rposition(|held| held == b"FFMP");
    if let Some(vendor) = vendor {
        bytes[vendor..vendor + 4].copy_from_slice(b"appl");
    }
    let after = [
        atom(b"uuid", &[&[9; 16], b"after everything"]),
        atom(b"free", &[b"GPS 12.5 77.5"]),
        atom(
            b"meta",
            &[&[0; 4], &handler(b"nrtm"), &atom(b"xml ", &[b"<xml/>"])],
        ),
    ];
    bytes.extend(after.concat());
    std::fs::write(&path, &bytes).unwrap();
    let mut held = vec![sphere, lens, track];
    held.extend(own);
    held.extend(after);
    (path, held)
}

#[test]
fn a_cameras_file_keeps_every_box_and_byte_but_the_tag() {
    for name in ["camera.mov", "camera.mp4"] {
        let (source, held) = camera_video(name);
        let copy = folder().join(format!("copy-of-{name}"));
        change(&source, &copy, &artist("New")).unwrap();

        let (before, after) = (
            std::fs::read(&source).unwrap(),
            std::fs::read(&copy).unwrap(),
        );
        for part in &held {
            assert!(holds(&copy, part), "{name}: {part:?}");
        }
        // Everything stays where it was. The old header is made room to spare, with nothing left
        // in it, and the new one is after it all.
        let old = boxes_in(&before)
            .into_iter()
            .find(|(_, kind, _)| kind == b"moov")
            .unwrap();
        let mut marked = before.clone();
        marked[old.0 + 4..old.0 + 8].copy_from_slice(b"free");
        marked[old.0 + 8..old.0 + 8 + old.2.len()].fill(0);
        assert!(after[..before.len()] == marked, "{name}");
        assert_eq!(kinds(&after[before.len()..]), ["moov"], "{name}");

        // In the header too, only the box holding the tag is another.
        let new = &after[before.len() + 8..];
        let others = |header: &[u8]| -> Vec<Vec<u8>> {
            boxes_in(header)
                .iter()
                .filter(|(_, kind, _)| kind != b"udta")
                .map(|(_, kind, body)| atom(kind, &[body]))
                .collect()
        };
        assert!(others(new) == others(old.2), "{name}");

        assert_eq!(read_details(&copy).unwrap().tag("artist"), Some("New"));
        assert_eq!(
            tags_but(&copy, &["artist"]),
            tags_but(&source, &["artist"]),
            "{name}"
        );
        assert_eq!(packet_hashes(&copy), packet_hashes(&source), "{name}");
    }
}

#[test]
fn a_new_creation_time_changes_only_the_fields_that_hold_it() {
    let source = short_video("times.mp4", &["-movflags", "+faststart"]);
    let copy = folder().join("times-copy.mp4");
    change(&source, &copy, &at("2020-05-06T07:08:09.000000Z")).unwrap();
    let (before, after) = (
        std::fs::read(&source).unwrap(),
        std::fs::read(&copy).unwrap(),
    );
    assert_eq!(after.len(), before.len());
    // The old and the new time, counted in seconds from 1904.
    let old = (1_704_164_645_u32 + 2_082_844_800).to_be_bytes();
    let new = (1_588_748_889_u32 + 2_082_844_800).to_be_bytes();
    let mut expected = before.clone();
    let mut changed = 0;
    for kind in [b"mvhd", b"tkhd", b"mdhd"] {
        for place in 0..before.len() - 12 {
            if &before[place..place + 4] == kind {
                assert_eq!(before[place + 8..place + 12], old);
                expected[place + 8..place + 12].copy_from_slice(&new);
                changed += 1;
            }
        }
    }
    assert_eq!(changed, 5, "the file, and two for each of its two tracks");
    assert!(after == expected);
    assert_eq!(packet_hashes(&copy), packet_hashes(&source));
}

#[test]
fn a_header_before_the_picture_stays_there_when_the_change_fits() {
    let shown = |path: &Path| kinds(&std::fs::read(path).unwrap());
    let length = |path: &Path| std::fs::metadata(path).unwrap().len();
    // Room kept after the header for changes such as this.
    let roomy = short_video("roomy.mp4", &["-moov_size", "20000"]);
    assert_eq!(shown(&roomy), ["ftyp", "moov", "free", "free", "mdat"]);
    let copy = folder().join("roomy-copy.mp4");
    change(&roomy, &copy, &artist("Somebody")).unwrap();
    assert_eq!(shown(&copy), ["ftyp", "moov", "free", "mdat"]);
    assert_eq!(length(&copy), length(&roomy));
    assert_eq!(read_details(&copy).unwrap().tag("artist"), Some("Somebody"));
    assert_eq!(packet_hashes(&copy), packet_hashes(&roomy));

    // Some cameras hide places in boxes marked as room to spare.
    let mut bytes = std::fs::read(&roomy).unwrap();
    let spare = boxes_in(&bytes)[2].0 + 1000;
    bytes[spare..spare + 9].copy_from_slice(b"GPS 12.50");
    let hidden = folder().join("hidden.mp4");
    std::fs::write(&hidden, &bytes).unwrap();
    change(&hidden, &copy, &artist("Somebody")).unwrap();
    assert_eq!(
        shown(&copy),
        ["ftyp", "free", "free", "free", "mdat", "moov"]
    );
    assert!(holds(&copy, b"GPS 12.50"));
    assert_eq!(packet_hashes(&copy), packet_hashes(&hidden));

    // Once at the end the header can grow and shrink there, so changes don't pile up.
    let again = folder().join("roomy-again.mp4");
    change(&copy, &again, &artist("Me")).unwrap();
    assert_eq!(
        shown(&again),
        ["ftyp", "free", "free", "free", "mdat", "moov"]
    );
    assert_eq!(length(&again), length(&copy) - 6);
    assert_eq!(read_details(&again).unwrap().tag("artist"), Some("Me"));
    assert_eq!(packet_hashes(&again), packet_hashes(&hidden));
}

#[test]
fn picture_and_sound_running_to_the_end_of_the_file_get_their_real_size() {
    let source = short_video("unsized.mp4", &["-movflags", "+faststart"]);
    let mut bytes = std::fs::read(&source).unwrap();
    let (last, kind, held) = *boxes_in(&bytes).last().unwrap();
    assert_eq!(&kind, b"mdat");
    let size = held.len() as u32 + 8;
    let hashes = packet_hashes(&source);
    bytes[last..last + 4].fill(0);
    std::fs::write(&source, &bytes).unwrap();
    let copy = folder().join("unsized-copy.mp4");
    change(&source, &copy, &artist("New")).unwrap();
    let after = std::fs::read(&copy).unwrap();
    assert_eq!(after[last..last + 4], size.to_be_bytes());
    assert_eq!(kinds(&after).last().unwrap(), "moov");
    assert_eq!(packet_hashes(&copy), hashes);
}

#[test]
fn a_date_is_written_as_far_as_the_file_can_hold_it() {
    let source = short_video("dates.mp4", &[]);
    let copy = folder().join("dates-copy.mp4");
    let written = |path: &Path| {
        let bytes = std::fs::read(path).unwrap();
        let place = bytes.windows(4).rposition(|kind| kind == b"mvhd").unwrap();
        u32::from_be_bytes(bytes[place + 8..place + 12].try_into().unwrap())
    };
    for (moment, seconds) in [
        ("1904-01-01T00:00:01.000000Z", 1),
        ("1950-06-01T12:00:00.000000Z", 1_464_782_400),
        ("1969-12-31T23:59:59.000000Z", 2_082_844_799),
        ("2040-02-06T06:28:15.000000Z", u32::MAX),
        ("", 0),
    ] {
        change(&source, &copy, &at(moment)).unwrap();
        assert_eq!(written(&copy), seconds, "{moment}");
    }
    assert_eq!(read_details(&copy).unwrap().tag("creation_time"), None);
    std::fs::remove_file(&copy).unwrap();
    for moment in ["1903-12-31T23:59:59.000000Z", "2040-02-06T06:28:16.000000Z"] {
        let refused = change(&source, &copy, &at(moment)).unwrap_err();
        assert_eq!(refused, "It can't hold that date.", "{moment}");
        assert!(!copy.exists());
    }
}

#[test]
fn a_creation_time_before_1970_reads_back_as_it_was_written() {
    let copy = folder().join("old-copy.mp4");
    let again = folder().join("old-again.mp4");
    let made = |path: &Path| {
        let details = read_details(path).unwrap();
        details.tag("creation_time").map(str::to_owned)
    };
    // The last is kept as FFmpeg keeps a recording that is still growing.
    for (name, more) in [
        ("old.mp4", &[][..]),
        ("old.mov", &[]),
        (
            "old-pieces.mp4",
            &["-movflags", "empty_moov+default_base_moof"],
        ),
    ] {
        let source = short_video(name, more);
        assert_eq!(
            made(&source).as_deref(),
            Some("2024-01-02T03:04:05.000000Z")
        );
        let mut bytes = std::fs::read(&source).unwrap();
        let place = bytes.windows(4).rposition(|kind| kind == b"mvhd").unwrap();
        // 1 June 1965, 07:08:09, in seconds from 1904.
        bytes[place + 8..place + 12].copy_from_slice(&1_938_150_489_u32.to_be_bytes());
        std::fs::write(&source, bytes).unwrap();
        let old = Some("1965-06-01T07:08:09.000000Z");
        assert_eq!(made(&source).as_deref(), old, "{name}");
    }
    let source = short_video("old.mp4", &[]);
    for moment in [
        "1965-06-01T07:08:09.000000Z",
        "1904-02-29T00:00:00.000000Z",
        "1969-12-31T23:59:59.000000Z",
        "1970-01-01T00:00:00.000000Z",
        "2000-02-29T12:00:00.000000Z",
        "2040-02-06T06:28:15.000000Z",
    ] {
        change(&source, &copy, &at(moment)).unwrap();
        assert_eq!(made(&copy).as_deref(), Some(moment));
        change(&copy, &again, &artist("New")).unwrap();
        assert_eq!(
            made(&again).as_deref(),
            Some(moment),
            "another change keeps it"
        );
    }
    change(&copy, &again, &at("")).unwrap();
    assert_eq!(made(&again), None);
}

/// Sets the times of every box of these kinds to those given.
fn set_all_times(path: &Path, kinds: &[&[u8; 4]], made: u32, modified: u32) {
    let mut bytes = std::fs::read(path).unwrap();
    for place in 0..bytes.len() - 12 {
        if kinds.iter().any(|kind| bytes[place..place + 4] == **kind) {
            assert_eq!(bytes[place + 4], 0, "times of four bytes");
            bytes[place + 8..place + 12].copy_from_slice(&made.to_be_bytes());
            bytes[place + 12..place + 16].copy_from_slice(&modified.to_be_bytes());
        }
    }
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn a_camera_that_counts_from_1970_keeps_its_date() {
    let made = |path: &Path| {
        let details = read_details(path).unwrap();
        details.tag("creation_time").map(str::to_owned)
    };
    let every = [b"mvhd", b"tkhd", b"mdhd"];
    let copy = folder().join("since-1970-copy.mp4");
    let again = folder().join("since-1970-again.mp4");
    let source = short_video("since-1970.mp4", &[]);
    // 2024-01-02 03:04:05, in seconds from 1970, and saved a minute later.
    set_all_times(&source, &every, 1_704_164_645, 1_704_164_705);
    let camera = Some("2024-01-02T03:04:05.000000Z");
    assert_eq!(made(&source).as_deref(), camera);
    change(&source, &copy, &artist("New")).unwrap();
    assert_eq!(made(&copy).as_deref(), camera);

    // The same file with no times at all, and an ordinary one.
    let empty = short_video("no-times.mp4", &[]);
    set_all_times(&empty, &every, 0, 0);
    assert_eq!(made(&empty), None);
    let ordinary = short_video("ordinary.mp4", &[]);
    for source in [&source, &empty, &ordinary] {
        for moment in [
            "1950-06-01T12:00:00.000000Z",
            "1965-06-01T07:08:09.000000Z",
            "2019-03-04T05:06:07.000000Z",
        ] {
            change(source, &copy, &at(moment)).unwrap();
            assert_eq!(made(&copy).as_deref(), Some(moment), "{source:?}");
            change(&copy, &again, &artist("New")).unwrap();
            assert_eq!(made(&again).as_deref(), Some(moment), "{source:?}");
        }
    }
}

#[test]
fn when_a_file_was_last_changed_is_only_written_to_settle_an_old_date() {
    let times = |path: &Path, kind: &[u8; 4]| {
        let bytes = std::fs::read(path).unwrap();
        let place = bytes.windows(4).rposition(|held| held == kind).unwrap();
        u32::from_be_bytes(bytes[place + 12..place + 16].try_into().unwrap())
    };
    let every = [b"mvhd", b"tkhd", b"mdhd"];
    let copy = folder().join("settled-copy.mp4");
    let source = short_video("settled.mp4", &[]);
    for (modified, moment, settled) in [
        (0, "1965-06-01T07:08:09.000000Z", true),
        (1_704_164_705, "1965-06-01T07:08:09.000000Z", true),
        (3_787_009_445, "1965-06-01T07:08:09.000000Z", false),
        (0, "2019-03-04T05:06:07.000000Z", false),
        (1_704_164_705, "2019-03-04T05:06:07.000000Z", false),
        (0, "", false),
    ] {
        set_all_times(&source, &every, 1_704_164_645, modified);
        change(&source, &copy, &at(moment)).unwrap();
        // Any moment from 2025 on, in seconds from 1904.
        let now = times(&copy, b"mvhd") > 3_818_534_400;
        assert_eq!(now, settled, "{modified} {moment}");
        assert!(settled || times(&copy, b"mvhd") == modified);
        assert_eq!(times(&copy, b"tkhd"), modified);
        assert_eq!(times(&copy, b"mdhd"), modified);
    }
}

#[test]
fn a_changed_artist_is_nowhere_in_the_copy() {
    let old = "Somebody Who Asked To Be Left Out";
    let tag = format!("artist={old}");
    let copy = folder().join("left-out-copy.mp4");
    for (name, more) in [
        ("left-out-end.mp4", &[][..]),
        ("left-out-start.mp4", &["-movflags", "+faststart"]),
        ("left-out-room.mp4", &["-moov_size", "20000"]),
        ("left-out.mov", &["-movflags", "+faststart"]),
        (
            "left-out-pieces.mp4",
            &["-movflags", "empty_moov+default_base_moof"],
        ),
    ] {
        let source = short_video(name, &[&["-metadata", &tag], more].concat());
        assert!(holds(&source, old.as_bytes()), "{name}");
        // Taken away, shorter, as long, and too long for where the header was.
        let longer = "Someone else ".repeat(20);
        for new in ["", "Me", "Another Person Of The Same Length.", &longer] {
            change(&source, &copy, &artist(new)).unwrap();
            assert!(!holds(&copy, b"Somebody Who"), "{name}: {new}");
            assert!(!holds(&copy, b"Left Out"), "{name}: {new}");
            let details = read_details(&copy).unwrap();
            assert_eq!(details.tag("artist").unwrap_or_default(), new.trim_end());
            assert_eq!(packet_hashes(&copy), packet_hashes(&source), "{name}");
        }
    }
}

/// Two recordings as BareClip writes them, a video with two named sound tracks and a sound.
fn recordings() -> [PathBuf; 2] {
    static MADE: std::sync::OnceLock<[PathBuf; 2]> = std::sync::OnceLock::new();
    MADE.get_or_init(make_recordings).clone()
}

fn make_recordings() -> [PathBuf; 2] {
    use crate::{
        BgraConverter, Quality, SOUND_CHANNELS, SOUND_RATE, SoundFile, SoundLabel, VideoFormat,
        VideoSettings, VideoWriter,
    };
    let label = |title: &str| SoundLabel {
        title: Some(title.to_owned()),
        language: None,
    };
    // A tenth of a second that is never the same twice.
    let sound = |tenth: usize| -> Vec<f32> {
        (0..SOUND_RATE as usize / 10 * SOUND_CHANNELS)
            .map(|at| ((at * (tenth + 3)) as f32 * 0.01).sin() * 0.3)
            .collect()
    };
    let video = folder().join("recorded.mp4");
    let settings = VideoSettings {
        width: 320,
        height: 180,
        frame_rate: (10, 1),
        sound_tracks: vec![label("PC sound"), label("Microphone")],
        quality: Quality::default(),
        format: VideoFormat::H264,
    };
    let mut writer = VideoWriter::create_growing(&video, &settings).unwrap();
    let mut converter = BgraConverter::new((320, 180), (320, 180)).unwrap();
    for tenth in 0..40 {
        let shade = tenth as u8 * 6;
        let picture = converter
            .convert(&[shade, 90, 200, 255].repeat(320 * 180), 320 * 4)
            .unwrap();
        writer.write_picture(&picture.view()).unwrap();
        writer.write_sound(0, &sound(tenth)).unwrap();
        writer.write_sound(1, &sound(tenth + 50)).unwrap();
    }
    writer.finish().unwrap();
    let voice = folder().join("recorded.m4a");
    let mut writer = SoundFile::create_growing(&voice, &[label("Voice")]).unwrap();
    for tenth in 0..40 {
        writer.write(0, &sound(tenth)).unwrap();
    }
    writer.finish().unwrap();
    [video, voice]
}

/// The names of a recording's sound tracks, where MP4 keeps them.
fn track_names(path: &Path) -> Vec<String> {
    let input = format::input(path).unwrap();
    let sounds = input
        .streams()
        .filter(|stream| stream.parameters().medium() == Type::Audio);
    sounds
        .map(|stream| stream.metadata().get("handler_name").unwrap().to_owned())
        .collect()
}

/// The packets from a moment near the end, found by the list of pieces.
fn late_packets(path: &Path) -> Vec<u8> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-ss", "3", "-i"])
        .arg(path)
        .args(["-map", "0", "-c", "copy", "-f", "framemd5", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    output.stdout
}

/// Checks that each place in the lists at the end is where a piece starts. Gives how many.
fn listed_pieces(path: &Path) -> usize {
    let bytes = std::fs::read(path).unwrap();
    let boxes = boxes_in(&bytes);
    let pieces: Vec<u64> = boxes
        .iter()
        .filter(|(_, kind, _)| kind == b"moof")
        .map(|(at, _, _)| *at as u64)
        .collect();
    let (_, kind, lists) = boxes.last().unwrap();
    assert_eq!(kind, b"mfra");
    let mut listed = 0;
    for (_, _, list) in boxes_in(lists).iter().filter(|held| &held.1 == b"tfra") {
        let count = u32::from_be_bytes(list[12..16].try_into().unwrap());
        assert_eq!(list[0], 1, "places of eight bytes");
        for entry in list[16..].chunks_exact((list.len() - 16) / count as usize) {
            let place = u64::from_be_bytes(entry[8..16].try_into().unwrap());
            assert!(pieces.contains(&place), "{place} in {pieces:?}");
            listed += 1;
        }
    }
    listed
}

#[test]
fn a_recordings_artist_and_date_change_with_everything_else_kept() {
    let moment = "2020-05-06T07:08:09.000000Z";
    for (source, names) in recordings()
        .iter()
        .zip([&["PC sound", "Microphone"][..], &["Voice"]])
    {
        let extension = source.extension().unwrap().to_str().unwrap();
        let named = folder().join(format!("recorded-named.{extension}"));
        let dated = folder().join(format!("recorded-dated.{extension}"));
        let before = std::fs::read(source).unwrap();
        assert!(kinds(&before).contains(&"moof".to_owned()));
        assert!(listed_pieces(source) > 2);
        let hashes = packet_hashes(source);
        let late = late_packets(source);
        let check = |path: &Path| {
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(kinds(&bytes), kinds(&before));
            assert_eq!(packet_hashes(path), hashes);
            assert!(late_packets(path) == late);
            assert_eq!(listed_pieces(path), listed_pieces(source));
            assert_eq!(track_names(path), names);
            assert_eq!(
                crate::probe(path).unwrap().duration,
                crate::probe(source).unwrap().duration
            );
            bytes.len()
        };
        // No room for the tag, so everything after the header moves.
        change(source, &named, &artist("Somebody")).unwrap();
        assert!(check(&named) > before.len());
        assert_eq!(
            read_details(&named).unwrap().tag("artist"),
            Some("Somebody")
        );
        // A date takes no more room, whether or not there was one.
        change(&named, &dated, &at(moment)).unwrap();
        assert_eq!(check(&dated), check(&named));
        let details = read_details(&dated).unwrap();
        assert_eq!(details.tag("creation_time"), Some(moment));
        assert_eq!(details.tag("artist"), Some("Somebody"));
        // Taking the tag away again gives back what was there.
        let without = folder().join(format!("recorded-without.{extension}"));
        change(&named, &without, &artist("")).unwrap();
        assert_eq!(packet_hashes(&without), hashes);
        assert_eq!(read_details(&without).unwrap().tag("artist"), None);

        // As if BareClip stopped partway through a second, and partway through a box's start.
        let last = boxes_in(&before)
            .iter()
            .rfind(|(_, kind, _)| kind == b"mdat")
            .unwrap()
            .0;
        for end in [last + 40, last + 5] {
            let cut = folder().join(format!("recorded-cut.{extension}"));
            std::fs::write(&cut, &before[..end]).unwrap();
            change(&cut, &named, &artist("Somebody")).unwrap();
            assert_eq!(packet_hashes(&named), packet_hashes(&cut));
            assert_eq!(
                read_details(&named).unwrap().tag("artist"),
                Some("Somebody")
            );
        }
    }
}

#[test]
fn pieces_that_say_where_they_are_still_do_once_moved() {
    let source = short_video("absolute.mp4", &["-movflags", "frag_keyframe+empty_moov"]);
    let bytes = std::fs::read(&source).unwrap();
    let place = bytes.windows(4).position(|kind| kind == b"tfhd").unwrap();
    assert_eq!(bytes[place + 7] & 1, 1, "it says where it is in the file");
    let copy = folder().join("absolute-copy.mp4");
    change(&source, &copy, &artist("New")).unwrap();
    assert!(std::fs::metadata(&copy).unwrap().len() > bytes.len() as u64);
    assert_eq!(packet_hashes(&copy), packet_hashes(&source));
}

#[test]
fn a_recording_with_unknown_boxes_can_still_change_what_takes_no_more_room() {
    let source = short_video("known.mp4", &["-movflags", "empty_moov+default_base_moof"]);
    let mut bytes = std::fs::read(&source).unwrap();
    let unknown = atom(b"uuid", &[&[9; 16], b"after everything"]);
    bytes.extend(&unknown);
    std::fs::write(&source, &bytes).unwrap();
    let copy = folder().join("known-copy.mp4");
    change(&source, &copy, &at("2020-05-06T07:08:09.000000Z")).unwrap();
    assert!(holds(&copy, &unknown));
    assert_eq!(packet_hashes(&copy), packet_hashes(&source));
}

#[test]
fn a_file_laid_out_in_a_way_that_could_lose_something_is_refused() {
    let plain = std::fs::read(short_video("plain.mp4", &[])).unwrap();
    let header = boxes_in(&plain).last().unwrap().0;
    let with_inside = |extra: &[u8]| {
        let mut bytes = plain.clone();
        add_inside(&mut bytes, &[b"moov"], extra);
        bytes
    };
    let claims = |size: u32| {
        let mut bytes = plain.clone();
        bytes[header..header + 4].copy_from_slice(&size.to_be_bytes());
        bytes
    };
    let pieces = short_video("pieces.mp4", &["-movflags", "empty_moov+default_base_moof"]);
    let pieces = std::fs::read(pieces).unwrap();
    let first = boxes_in(&pieces)
        .iter()
        .find(|(_, kind, _)| kind == b"moof")
        .unwrap()
        .0;
    let pieces_with_inside = |around: &[&[u8; 4]], extra: &[u8]| {
        let mut bytes = pieces.clone();
        add_inside(&mut bytes, around, extra);
        bytes
    };
    let places = atom(b"gps ", &[&[0; 8], b"places"]);
    let unknown = atom(b"uuid", &[&[9; 16], b"after everything"]);
    // One place for each track, which is not where a piece starts.
    let mut lost = pieces.clone();
    let list = lost.windows(4).position(|kind| kind == b"tfra").unwrap();
    let wide = if lost[list + 4] == 1 { 8 } else { 4 };
    lost[list + 20 + wide * 2 - 1] += 1;
    let odd = "It is laid out in a way BareClip doesn't know, so something in it could be lost.";
    let huge = [&u32::to_be_bytes(1)[..], b"moov", &u64::MAX.to_be_bytes()].concat();
    for (what, bytes, says) in [
        (
            "pieces and a list of places",
            pieces_with_inside(&[b"moov"], &places),
            odd,
        ),
        (
            "pieces and an unknown box",
            [&pieces[..], &unknown].concat(),
            odd,
        ),
        (
            "pieces before the header",
            [&pieces[first..], &pieces[..first]].concat(),
            odd,
        ),
        ("a list of pieces that are not there", lost, odd),
        ("two headers", [&plain[..], &plain[header..]].concat(), odd),
        ("no header", plain[..header].to_vec(), odd),
        ("compressed", with_inside(&atom(b"cmov", &[&[0; 8]])), odd),
        ("broken tags", with_inside(&atom(b"udta", &[&[9; 11]])), odd),
        ("broken list", with_inside(&atom(b"meta", &[&[0; 3]])), odd),
        ("bytes left over", [&plain[..], b"left over"].concat(), odd),
        ("a size past the end", claims(u32::MAX), odd),
        ("a size of nothing", claims(3), odd),
        ("a huge size", [&plain[..header], &huge].concat(), odd),
    ] {
        let source = folder().join("odd.mp4");
        std::fs::write(&source, &bytes).unwrap();
        let copy = folder().join("odd-copy.mp4");
        let refused = change(&source, &copy, &artist("New")).unwrap_err();
        assert_eq!(refused, says, "{what}");
        assert!(!copy.exists(), "{what}");
        assert!(std::fs::read(&source).unwrap() == bytes, "{what}");
    }
}

#[test]
fn a_cover_or_picture_details_a_copy_would_lose_are_named() {
    let cover = folder().join("cover.png");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=64x64",
            "-frames:v",
            "1",
        ],
        &cover,
    );
    let source = short_video(
        "cover.mkv",
        &[
            "-attach",
            cover.to_str().unwrap(),
            "-metadata:s:t",
            "mimetype=image/png",
        ],
    );
    let copy = folder().join("cover-copy.mkv");
    assert_eq!(
        change(&source, &copy, &artist("New")).unwrap_err(),
        "Other details in it would be lost: cover picture."
    );
    assert!(!copy.exists());

    let turned = folder().join("turned.mp4");
    let upright = short_video("upright.mp4", &[]);
    ffmpeg(
        &[
            "-display_rotation",
            "90",
            "-i",
            upright.to_str().unwrap(),
            "-c",
            "copy",
        ],
        &turned,
    );
    let details = &TagChanges::default();
    assert!(lost_tags(&upright, &upright, details).unwrap().is_empty());
    assert_eq!(
        lost_tags(&turned, &upright, details).unwrap(),
        ["display matrix"]
    );
}

/// The names Info gives a file's sound tracks.
fn names_shown(path: &Path) -> Vec<String> {
    let streams = read_details(path).unwrap().streams;
    streams
        .into_iter()
        .filter_map(|stream| match stream {
            StreamDetails::Sound { name, .. } => Some(name.unwrap_or_default()),
            StreamDetails::Picture { .. } => None,
        })
        .collect()
}

#[test]
fn the_sound_tracks_of_bareclips_own_files_show_their_names() {
    let [video, voice] = recordings();
    assert_eq!(names_shown(&video), ["PC sound", "Microphone"]);
    assert_eq!(names_shown(&voice), ["Voice"]);

    // One that isn't a recording is written whole rather than in pieces.
    let whole = folder().join("whole.m4a");
    let labels = ["Music", "Speech"].map(|title| crate::SoundLabel {
        title: Some(title.to_owned()),
        language: None,
    });
    let mut writer = crate::SoundFile::create(&whole, &labels).unwrap();
    for track in 0..2 {
        writer.write(track, &[0.1; 9600]).unwrap();
    }
    writer.finish().unwrap();
    assert_eq!(names_shown(&whole), ["Music", "Speech"]);

    // One nobody named only has the name of what wrote it.
    let unnamed = folder().join("unnamed.m4a");
    ffmpeg(
        &["-f", "lavfi", "-i", "sine=duration=1", "-c:a", "aac"],
        &unnamed,
    );
    assert_eq!(names_shown(&unnamed), [""]);
}

/// An Ogg or Opus song with tags, which ends partway through a packet.
fn ogg_song(name: &str, codec: &str) -> PathBuf {
    let path = folder().join(name);
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=sample_rate=48000:duration=3.0033",
            "-c:a",
            codec,
            "-metadata",
            "artist=Old",
            "-metadata",
            "title=Song",
            "-metadata",
            "album=First",
            "-metadata",
            "custom=kept",
        ],
        &path,
    );
    path
}

/// Every sample heard in a file.
fn samples_of(path: &Path) -> Vec<u8> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "s16le", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
}

#[test]
fn an_ogg_or_opus_songs_artist_changes_and_its_other_tags_stay() {
    for (name, codec) in [("song.ogg", "libvorbis"), ("song.opus", "libopus")] {
        let source = ogg_song(name, codec);
        let details = read_details(&source).unwrap();
        assert_eq!(details.tag("artist"), Some("Old"), "{name}");
        assert_eq!(details.tag("title"), Some("Song"), "{name}");

        for (wanted, shown) in [("Björk", Some("Björk")), ("", None)] {
            let copy = folder().join(format!("changed-{name}"));
            change(&source, &copy, &artist(wanted)).unwrap();

            let changed = read_details(&copy).unwrap();
            assert_eq!(changed.tag("artist"), shown, "{name}");
            for (key, value) in [("title", "Song"), ("album", "First"), ("custom", "kept")] {
                assert_eq!(changed.tag(key), Some(value), "{name}");
            }
            assert!(samples_of(&copy) == samples_of(&source), "{name}");
        }
    }
}

#[test]
fn an_ogg_songs_cover_that_a_copy_would_lose_is_named() {
    // The picture as Ogg keeps it: what it is, its kind and its size, in a tag of its own.
    let cover = "AAAAAwAAAAlpbWFnZS9wbmcAAAAAAAAAAQAAAAEAAAAYAAAAAAAAAEWJUE5HDQoaCgAAAA1JSERSAAAA\
                 AQAAAAEIAgAAAJB3U94AAAAMSURBVHicY/jPwAAAAwEBAMn+ku8AAAAASUVORK5CYII=";
    let plain = ogg_song("plain.ogg", "libvorbis");
    let source = folder().join("covered.ogg");
    ffmpeg(
        &[
            "-i",
            plain.to_str().unwrap(),
            "-c",
            "copy",
            "-metadata:s:a:0",
            &format!("METADATA_BLOCK_PICTURE={cover}"),
        ],
        &source,
    );
    assert!(crate::read_cover(&source).unwrap().is_some());
    let copy = folder().join("covered-copy.ogg");

    assert_eq!(
        change(&source, &copy, &artist("New")).unwrap_err(),
        "Other details in it would be lost: cover picture."
    );
    assert!(!copy.exists());
}
