//! Exports beside files that already have the names an export's working files would take.

#[path = "../../bareclip-media/tests/common/mod.rs"]
mod common;

use std::{
    fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use bareclip_core::splice::CutMode;
use bareclip_export::{
    ProjectReport, SoundPlan, export_project, export_sound_only, export_with_new_sound,
};
use bareclip_media::{ExportRequest, MediaError, probe};
use common::*;

/// A folder holding only copies of a video under these names.
fn folder_of(name: &str, others: &[&str]) -> PathBuf {
    let folder = output_dir().join(format!("beside-{name}"));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the folder can be made");
    for other in others {
        fs::copy(h264_mp4(), folder.join(other)).expect("it can be copied");
    }
    folder
}

/// Checks that the folder holds these files and `finished`, and that these are as they were.
fn assert_kept(folder: &Path, others: &[&str], finished: Option<&str>) {
    let mut names: Vec<_> = fs::read_dir(folder)
        .expect("the folder can be read")
        .map(|entry| entry.expect("it is listed").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut wanted: Vec<_> = others.iter().copied().chain(finished).collect();
    wanted.sort_unstable();
    assert_eq!(names, wanted);
    let original = fs::read(h264_mp4()).expect("it can be read");
    for other in others {
        let kept = fs::read(folder.join(other)).expect("it is still there");
        assert!(kept == original, "{other} changed");
    }
}

#[test]
fn a_redrawn_export_keeps_a_source_with_its_working_files_name() {
    let others = ["trip.partial.mp4"];
    let folder = folder_of("redrawn", &others);
    let mut parts = parts_of(&folder.join(others[0]), vec![range(0.0, 1.0)]);
    parts.extend(parts_of(&different_size_mp4(), vec![range(0.0, 1.0)]));
    let request = ExportRequest {
        output: folder.join("trip.mp4"),
        parts,
        mode: CutMode::FrameExact,
    };

    let stopped = export_project(&request, &AtomicBool::new(true), &|_| {});
    assert!(matches!(stopped, Err(MediaError::Cancelled)));
    assert_kept(&folder, &others, None);

    let report = export_project(&request, &AtomicBool::new(false), &|_| {}).expect("it exports");
    assert!(matches!(report, ProjectReport::Full(_)), "{report:?}");
    assert_kept(&folder, &others, Some("trip.mp4"));
    assert_eq!(decode_video(&request.output).len(), 60);
}

#[test]
fn an_export_with_new_sound_keeps_sources_with_its_working_files_names() {
    let others = [
        ".trip.mp4.picture.mp4",
        ".trip.mp4.sound.m4a",
        "trip.partial.mp4",
    ];
    let folder = folder_of("new-sound", &others);
    let parts: Vec<_> = others
        .iter()
        .flat_map(|other| parts_of(&folder.join(other), vec![range(0.0, 1.0)]))
        .collect();
    let videos = [probe(&parts[0].input).expect("it can be read")];
    let plan = SoundPlan::as_recorded(&parts, &videos);
    let request = ExportRequest {
        output: folder.join("trip.mp4"),
        parts,
        mode: CutMode::FrameExact,
    };

    let stopped = export_with_new_sound(&request, &plan, &AtomicBool::new(true), &|_| {});
    assert!(matches!(stopped, Err(MediaError::Cancelled)));
    assert_kept(&folder, &others, None);

    export_with_new_sound(&request, &plan, &AtomicBool::new(false), &|_| {}).expect("it exports");
    assert_kept(&folder, &others, Some("trip.mp4"));
    assert_eq!(decode_video(&request.output).len(), 90);
    assert_eq!(decode_audio(&request.output).len(), 1);
}

#[test]
fn a_sound_export_keeps_a_source_with_its_working_files_name() {
    let others = [".trip.m4a.working.m4a"];
    let folder = folder_of("sound", &others);
    let parts = parts_of(&folder.join(others[0]), vec![range(0.0, 2.0)]);
    let videos = [probe(&parts[0].input).expect("it can be read")];
    let plan = SoundPlan::as_recorded(&parts, &videos);
    let output = folder.join("trip.m4a");

    let stopped = export_sound_only(&plan, &output, &AtomicBool::new(true), &|_| {});
    assert!(matches!(stopped, Err(MediaError::Cancelled)));
    assert_kept(&folder, &others, None);

    export_sound_only(&plan, &output, &AtomicBool::new(false), &|_| {}).expect("it exports");
    assert_kept(&folder, &others, Some("trip.m4a"));
    let length = probe(&output)
        .expect("it can be read")
        .duration
        .as_seconds();
    assert!((length - 2.0).abs() < 0.1, "{length}");
}

#[test]
fn an_export_that_cant_take_its_name_leaves_no_working_files() {
    let folder = folder_of("held", &[]);
    let parts = parts_of(&h264_mp4(), vec![range(0.0, 1.0)]);
    let videos = [probe(&parts[0].input).expect("it can be read")];
    let sound = SoundPlan::as_recorded(&parts, &videos);
    let request = |parts| ExportRequest {
        output: folder.join("trip.mp4"),
        parts,
        mode: CutMode::FrameExact,
    };
    let mut redrawn = parts_of(&different_size_mp4(), vec![range(0.0, 1.0)]);
    redrawn.extend(parts.clone());
    let output = folder.join("trip.mp4");
    fs::write(&output, "earlier").expect("it can be written");
    // Open in another program that lets nobody replace it.
    let held = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&output)
        .expect("it opens");

    let go = AtomicBool::new(false);
    export_project(&request(parts.clone()), &go, &|_| {}).expect_err("copied");
    export_project(&request(redrawn), &go, &|_| {}).expect_err("redrawn");
    export_with_new_sound(&request(parts.clone()), &sound, &go, &|_| {}).expect_err("new sound");
    let silent = SoundPlan::default();
    export_with_new_sound(&request(parts), &silent, &go, &|_| {}).expect_err("no sound");
    export_sound_only(&sound, &output, &go, &|_| {}).expect_err("only sound");

    drop(held);
    let names: Vec<_> = fs::read_dir(&folder)
        .expect("the folder can be read")
        .map(|entry| entry.expect("it is listed").file_name())
        .collect();
    assert_eq!(names, ["trip.mp4"]);
    assert_eq!(fs::read(&output).expect("it is still there"), b"earlier");
}
