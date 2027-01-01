//! Each way of making a file writes to a working file beside it first. These check that it never
//! takes the place of a file that was already there, and never stays behind.

mod common;

use std::{
    fs::{self, File},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use bareclip_core::{picture::BlackPicture, splice::CutMode};
use bareclip_media::{
    ExportRequest, GifWriter, MediaError, Quality, VideoFormat, VideoSettings, VideoWriter, export,
    export_picture_only, join_picture_and_sound,
};
use common::*;

type Export = fn(
    &ExportRequest,
    &AtomicBool,
    &dyn Fn(f32),
) -> Result<bareclip_media::ExportReport, MediaError>;

/// The two that copy packets.
const COPYING: [(&str, Export); 2] = [("whole", export), ("picture", export_picture_only)];

/// An empty folder of its own for a test.
fn empty_folder(name: &str) -> PathBuf {
    let folder = output_dir().join(format!("working-{name}"));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the folder can be made");
    folder
}

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .expect("the folder can be read")
        .map(|entry| entry.expect("it is listed").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn copy_of(input: &Path, output: PathBuf) -> ExportRequest {
    ExportRequest {
        output,
        parts: parts_of(input, vec![range(1.0, 3.0)]),
        mode: CutMode::FrameExact,
    }
}

/// Holds a file as a program does that lets nobody replace it.
fn hold(path: &Path) -> File {
    fs::write(path, "earlier").expect("it can be written");
    File::options()
        .read(true)
        .share_mode(0)
        .open(path)
        .expect("it opens")
}

fn settings(format: VideoFormat) -> VideoSettings {
    VideoSettings {
        width: 320,
        height: 180,
        frame_rate: (30, 1),
        bit_rate: 1_000_000,
        sound_tracks: Vec::new(),
        quality: Quality::default(),
        format,
    }
}

/// Writes a few black pictures, and then finishes the file or gives up on it.
fn draw(path: &Path, format: VideoFormat, finish: bool) -> Result<(), MediaError> {
    let picture = BlackPicture::new(320, 180);
    let settings = settings(format);
    if format == VideoFormat::Gif {
        let mut writer = GifWriter::create(path, &settings)?;
        writer.write_picture(&picture.view())?;
        if finish { writer.finish() } else { Ok(()) }
    } else {
        let mut writer = VideoWriter::create_with_any_of(path, &settings, &["libopenh264"])?;
        for _ in 0..5 {
            writer.write_picture(&picture.view())?;
        }
        if finish { writer.finish() } else { Ok(()) }
    }
}

#[test]
fn a_source_with_the_working_files_name_is_exported_and_kept() {
    for (name, export) in COPYING {
        let folder = empty_folder(&format!("source-{name}"));
        let source = folder.join("trip.partial.mkv");
        run_export(
            &h264_mp4(),
            &source,
            vec![range(0.0, 4.0)],
            CutMode::FrameExact,
        );
        let before = fs::read(&source).expect("it can be read");
        let request = copy_of(&source, folder.join("trip.mkv"));

        let stopped = export(&request, &AtomicBool::new(true), &|_| {});
        assert!(matches!(stopped, Err(MediaError::Cancelled)), "{stopped:?}");
        assert_eq!(names_in(&folder), ["trip.partial.mkv"], "{name}");
        assert!(fs::read(&source).expect("it is still there") == before);

        export(&request, &AtomicBool::new(false), &|_| {}).expect("it exports");
        assert_eq!(
            names_in(&folder),
            ["trip.mkv", "trip.partial.mkv"],
            "{name}"
        );
        assert!(fs::read(&source).expect("it is still there") == before);
        assert_eq!(
            numbers(&decode_video(&request.output)),
            (30..90).collect::<Vec<u32>>(),
            "{name}"
        );
    }
}

#[test]
fn a_picture_with_the_working_files_name_is_joined_to_sound_and_kept() {
    let folder = empty_folder("join");
    let picture = folder.join("trip.partial.mp4");
    fs::copy(silent_mp4(), &picture).expect("it can be copied");
    let before = fs::read(&picture).expect("it can be read");
    let output = folder.join("trip.mp4");

    join_picture_and_sound(&picture, Path::new("gone.m4a"), &output).expect_err("no such sound");
    assert_eq!(names_in(&folder), ["trip.partial.mp4"]);

    join_picture_and_sound(&picture, &beeps_44k_m4a(), &output).expect("they join");
    assert_eq!(names_in(&folder), ["trip.mp4", "trip.partial.mp4"]);
    assert!(fs::read(&picture).expect("it is still there") == before);
    assert_eq!(decode_video(&output).len(), 90);
    assert_eq!(decode_audio(&output).len(), 1);
}

#[test]
fn a_drawn_video_or_gif_leaves_files_with_its_working_names_alone() {
    for (format, extension, others) in [
        (
            VideoFormat::H264,
            "mp4",
            vec!["trip.partial 2.mp4", "trip.partial.mp4"],
        ),
        (
            VideoFormat::Gif,
            "gif",
            vec!["trip.partial.gif", "trip.partial.pictures"],
        ),
    ] {
        let folder = empty_folder(&format!("drawn-{extension}"));
        for other in &others {
            fs::write(folder.join(other), other).expect("it can be written");
        }
        let output = folder.join(format!("trip.{extension}"));
        for finish in [false, true] {
            draw(&output, format, finish).expect("it is written");
            let mut wanted: Vec<_> = others.iter().map(|other| (*other).to_owned()).collect();
            if finish {
                wanted.push(format!("trip.{extension}"));
            }
            wanted.sort();
            assert_eq!(names_in(&folder), wanted, "finished: {finish}");
            for other in &others {
                let kept = fs::read(folder.join(other)).expect("it is still there");
                assert_eq!(kept, other.as_bytes());
            }
        }
    }
}

#[test]
fn a_file_that_cant_be_started_leaves_nothing_behind() {
    let folder = empty_folder("cant-start");
    // Nothing writes the first kind, and a WAV can't hold a picture.
    for name in ["trip.nonsense", "trip.wav"] {
        let output = folder.join(name);
        for (_, export) in COPYING {
            let request = copy_of(&h264_mp4(), output.clone());
            export(&request, &AtomicBool::new(false), &|_| {}).expect_err("it can't be written");
        }
        join_picture_and_sound(&silent_mp4(), &beeps_44k_m4a(), &output)
            .expect_err("it can't be written");
        draw(&output, VideoFormat::H264, true).expect_err("it can't be written");
        assert_eq!(names_in(&folder), [""; 0], "{name}");
    }
}

#[test]
fn a_file_that_cant_take_its_name_leaves_only_the_one_that_has_it() {
    let folder = empty_folder("held");
    let video = folder.join("trip.mp4");
    let gif = folder.join("trip.gif");
    let held = [hold(&video), hold(&gif)];

    for (_, export) in COPYING {
        let request = copy_of(&h264_mp4(), video.clone());
        export(&request, &AtomicBool::new(false), &|_| {}).expect_err("the name is taken");
    }
    join_picture_and_sound(&silent_mp4(), &beeps_44k_m4a(), &video).expect_err("the name is taken");
    draw(&video, VideoFormat::H264, true).expect_err("the name is taken");
    draw(&gif, VideoFormat::Gif, true).expect_err("the name is taken");

    drop(held);
    assert_eq!(names_in(&folder), ["trip.gif", "trip.mp4"]);
    for path in [video, gif] {
        assert_eq!(fs::read(path).expect("it is still there"), b"earlier");
    }
}
