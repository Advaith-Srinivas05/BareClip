//! Which files can be opened. Files are known by what is in them, not by their names.

mod common;

use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

use bareclip_core::timeline::TimeRange;
use bareclip_media::{
    AudioPreview, MediaError, PictureReader, TagChanges, VideoPreview, cut_sound,
    join_picture_and_sound, picture_at, probe, read_cover, read_details, read_sound_shape,
    read_still, read_strip_pictures, scan_frames, write_with_tags,
};
use common::*;

fn folder(name: &str) -> PathBuf {
    let folder = output_dir().join(format!("open-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("the folder can be made");
    folder
}

/// Makes several files from one short moving picture and one short tone.
fn make(folder: &Path, files: &[(&str, &str)]) {
    let mut command = Command::new("ffmpeg");
    command
        .current_dir(folder)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc2=s=176x144:r=25:d=1"])
        .args(["-f", "lavfi", "-i", "sine=sample_rate=48000:duration=1"]);
    for (name, arguments) in files {
        command.args(arguments.split_whitespace()).arg(name);
    }
    let result = command.output().expect("ffmpeg is on PATH");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

const VIDEO: &str = "-map 0 -map 1 -c:v libopenh264 -c:a aac";
const SOUND: &str = "-map 1";
const PICTURE: &str = "-map 0 -frames:v 1";

/// One of every kind the app offers to open: `MEDIA_EXTENSIONS` in the app's `text.rs`.
const OFFERED: [(&str, &str); 28] = [
    ("a.mp4", VIDEO),
    ("a.mkv", VIDEO),
    ("a.mov", VIDEO),
    ("a.webm", "-map 0 -map 1 -c:v libsvtav1 -c:a libopus"),
    ("a.avi", VIDEO),
    ("a.ts", VIDEO),
    ("a.m4v", VIDEO),
    ("a.wmv", "-map 0 -map 1 -c:v wmv2 -c:a wmav2"),
    ("a.flv", VIDEO),
    ("a.3gp", VIDEO),
    ("a.mts", VIDEO),
    ("a.m2ts", VIDEO),
    ("a.mp3", SOUND),
    ("a.wav", SOUND),
    ("a.flac", SOUND),
    ("a.m4a", SOUND),
    ("a.aac", SOUND),
    ("a.ogg", SOUND),
    ("a.opus", SOUND),
    ("a.wma", SOUND),
    ("a.aiff", SOUND),
    ("a.mka", SOUND),
    ("a.jpg", PICTURE),
    ("a.jpeg", PICTURE),
    ("a.png", PICTURE),
    ("a.webp", PICTURE),
    ("a.bmp", PICTURE),
    ("a.gif", "-map 0"),
];

#[test]
fn every_kind_of_file_the_app_offers_opens() {
    let folder = folder("offered");
    make(&folder, &OFFERED);

    for (name, arguments) in OFFERED {
        let path = folder.join(name);
        let info = probe(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(info.is_sound_only(), arguments == SOUND, "{name}");
        read_details(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        if info.is_still() {
            read_still(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        }
    }
}

#[test]
fn a_file_opens_whatever_its_name_says_it_is() {
    let folder = folder("misnamed");
    let made = [
        // What cameras, phones, recorders and websites give the wrong name to.
        ("matroska.mp4", "-map 0 -map 1 -c:v libopenh264 -f matroska"),
        ("mpegts.mp4", "-map 0 -map 1 -c:v libopenh264 -f mpegts"),
        ("flv.mp4", "-map 0 -map 1 -c:v libopenh264 -c:a aac -f flv"),
        ("avi.mp4", "-map 0 -map 1 -c:v libopenh264 -f avi"),
        ("asf.mp4", "-map 0 -map 1 -c:v wmv2 -c:a wmav2 -f asf"),
        ("disc.mp4", "-map 0 -map 1 -c:v mpeg2video -c:a mp2 -f vob"),
        ("mov.avi", "-map 0 -map 1 -c:v libopenh264 -f mov"),
        ("broadcast.mov", "-map 0 -c:v mpeg2video -f mxf"),
        ("theora.webm", "-map 0 -c:v libtheora -f ogg"),
        ("bare.mp4", "-map 0 -c:v libopenh264 -f h264"),
        ("bare.mkv", "-map 0 -c:v libsvtav1 -f obu"),
        ("aac.mp3", "-map 1 -c:a aac -f adts"),
        ("m4a.mp3", "-map 1 -c:a aac -f mp4"),
        ("wav.mp3", "-map 1 -f wav"),
        ("mp3.wav", "-map 1 -f mp3"),
        ("flac.ogg", "-map 1 -f flac"),
        ("dolby.wav", "-map 1 -c:a ac3 -f ac3"),
        ("disc.wav", "-map 1 -c:a ac3 -f spdif"),
        ("png.jpg", "-map 0 -frames:v 1 -c:v png -f image2"),
        ("jpg.png", "-map 0 -frames:v 1 -c:v mjpeg -f image2"),
        ("webp.jpg", "-map 0 -frames:v 1 -c:v libwebp -f webp"),
        ("tiff.jpg", "-map 0 -frames:v 1 -c:v tiff -f image2"),
        ("moving.webp", "-map 0 -c:v libwebp_anim -f webp"),
        ("moving.png", "-map 0 -f apng"),
        ("gif.mp4", "-map 0 -f gif"),
    ];
    make(&folder, &made);

    for (name, _) in made {
        probe(&folder.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}

#[test]
fn a_song_named_as_another_kind_still_shows_its_cover() {
    let folder = folder("cover");
    make(
        &folder,
        &[(
            "song.wav",
            "-map 1 -map 0 -frames:v 1 -c:v png -disposition:v attached_pic -f mp3",
        )],
    );

    let cover = read_cover(&folder.join("song.wav")).expect("the song opens");

    assert!(cover.is_some());
}

/// A list of other files to play, which names a real video next to it.
const LISTS: [(&str, &str); 3] = [
    (
        "dash.mp4",
        r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1S"
 profiles="urn:mpeg:dash:profile:isoff-on-demand:2011"><Period><AdaptationSet mimeType="video/mp4">
<Representation id="1" bandwidth="1000"><BaseURL>real.mp4</BaseURL></Representation>
</AdaptationSet></Period></MPD>"#,
    ),
    ("concat.mp4", "ffconcat version 1.0\nfile real.mp4\n"),
    (
        "hls.m3u8",
        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\nreal.ts\n#EXT-X-ENDLIST\n",
    ),
];

#[test]
fn a_list_of_other_files_is_refused_everywhere_whatever_it_is_named() {
    let folder = folder("lists");
    make(&folder, &[("real.mp4", VIDEO), ("real.ts", VIDEO)]);
    let real = folder.join("real.mp4");
    let range = TimeRange {
        start: seconds(0.0),
        end: seconds(0.5),
    };
    let go = AtomicBool::new(false);

    for (name, list) in LISTS {
        let path = folder.join(name);
        std::fs::write(&path, list).expect("the list is written");
        let whole = seconds(1.0);
        let results = [
            ("probe", probe(&path).map(drop)),
            ("frames", scan_frames(&path, &go, |_| {}).map(drop)),
            ("details", read_details(&path).map(drop)),
            ("still", read_still(&path).map(drop)),
            ("cover", read_cover(&path).map(drop)),
            (
                "sound shape",
                read_sound_shape(&path, &go, |_| {}).map(drop),
            ),
            (
                "strip",
                read_strip_pictures(&path, whole, whole, (64, 64), &go, |_| {}),
            ),
            ("preview", VideoPreview::open(&path, 64, 64).map(drop)),
            ("sound", AudioPreview::open(&path, 48_000).map(drop)),
            ("pictures", PictureReader::open(&path).map(drop)),
            ("picture", picture_at(&path, seconds(0.0)).map(drop)),
            (
                "sound trim",
                cut_sound(&path, &folder.join("cut.m4a"), range, &go, &|_| {}).map(drop),
            ),
            (
                "joined picture",
                join_picture_and_sound(&path, &real, &folder.join("joined.mp4")),
            ),
            (
                "joined sound",
                join_picture_and_sound(&real, &path, &folder.join("joined.mp4")),
            ),
        ];
        for (reader, result) in results {
            assert!(
                matches!(result, Err(MediaError::UnknownKind)),
                "{name}, {reader}: {result:?}"
            );
        }
    }

    // MP4s are read without FFmpeg when their tags change, so each way needs its own list.
    std::fs::copy(folder.join("dash.mp4"), folder.join("dash.mkv")).expect("the list is copied");
    let write = |name: &str| {
        write_with_tags(
            &folder.join(name),
            &folder.join("tagged").with_extension(&name[5..]),
            &TagChanges::default(),
            &go,
            |_| {},
        )
    };
    let in_boxes = write("dash.mp4");
    assert!(
        matches!(in_boxes, Err(MediaError::CannotChangeTags(_))),
        "{in_boxes:?}"
    );
    let other = write("dash.mkv");
    assert!(matches!(other, Err(MediaError::UnknownKind)), "{other:?}");
}

/// Such a name can't be given to FFmpeg, so the file is opened another way.
#[test]
fn a_list_under_a_name_that_isnt_unicode_is_refused_too() {
    let folder = folder("broken-lists");
    make(&folder, &[("real.mp4", VIDEO), ("real.ts", VIDEO)]);
    // Half an emoji.
    let broken = folder.join(OsString::from_wide(&[0xD83D, 0x2E, 0x6D, 0x70, 0x34]));
    assert!(broken.to_str().is_none());

    std::fs::copy(folder.join("real.mp4"), &broken).expect("Windows allows the name");
    probe(&broken).expect("a real video under it opens");

    for (name, list) in LISTS {
        std::fs::write(&broken, list).expect("the list is written");
        let opened = probe(&broken);
        // Without its name, a playlist isn't taken for one at all.
        assert!(
            matches!(opened, Err(MediaError::UnknownKind | MediaError::Ffmpeg(_))),
            "{name}: {opened:?}"
        );
        if name == "dash.mp4" {
            assert!(matches!(opened, Err(MediaError::UnknownKind)), "{opened:?}");
        }
    }
    std::fs::remove_file(&broken).expect("nothing holds on to it");
}
