//! Plays real video files through the preview decoders.

mod common;

use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

use bareclip_media::{
    AudioChunk, AudioPreview, AudioStep, DecodeStep, MediaInfo, PreviewFrame, SoundFile,
    VideoPreview, probe, read_cover, read_details, read_sound_shape, read_still, scan_frames,
};
use common::*;

/// Reads a frame number back from a preview picture.
fn number_of(frame: &PreviewFrame) -> u32 {
    let width = frame.width as usize;
    let row = width * 4 * (frame.height as usize / 2);
    let mut number = 0;
    for bit in 0..16 {
        let x = bit * 20 + 10;
        if frame.rgba[row + x * 4] > 128 {
            number |= 1 << bit;
        }
    }
    number
}

fn open(path: &Path) -> VideoPreview {
    VideoPreview::open(path, 1280, 720).expect("the preview opens")
}

/// Moves to an exact frame the way the player does.
fn frame_at(preview: &mut VideoPreview, pts: i64) -> PreviewFrame {
    preview.seek(pts).expect("seeking works");
    loop {
        match preview.next_step(Some(pts)).expect("decoding works") {
            DecodeStep::Frame(frame) => return frame,
            DecodeStep::Skipped => {}
            DecodeStep::End => panic!("the video ended before {pts}"),
        }
    }
}

#[test]
fn playback_shows_every_frame_in_order() {
    let mut preview = open(&h264_mp4());

    let mut shown = Vec::new();
    loop {
        match preview.next_step(None).expect("decoding works") {
            DecodeStep::Frame(frame) => shown.push(number_of(&frame)),
            DecodeStep::Skipped => panic!("nothing should be skipped"),
            DecodeStep::End => break,
        }
    }

    assert_eq!(shown, (0..300).collect::<Vec<u32>>());
}

#[test]
fn seeking_lands_on_the_exact_frame() {
    let path = h264_mp4();
    let index = index_of(&path);
    let mut preview = open(&path);
    let mut displayed: Vec<i64> = index.frames().iter().map(|frame| frame.pts).collect();
    displayed.sort_unstable();

    // Forwards, backwards, on keyframes and between them.
    for number in [0_usize, 45, 30, 299, 10, 151, 150, 149, 1] {
        let frame = frame_at(&mut preview, displayed[number]);
        assert_eq!(
            number_of(&frame) as usize,
            number,
            "seeking to frame {number}"
        );
    }
}

#[test]
fn seeking_works_with_b_frames() {
    let path = b_frames_two_tracks_mkv();
    let index = index_of(&path);
    let mut preview = open(&path);
    let mut displayed: Vec<i64> = index.frames().iter().map(|frame| frame.pts).collect();
    displayed.sort_unstable();

    for number in [100_usize, 3, 201, 64, 65, 66, 0, 299] {
        let frame = frame_at(&mut preview, displayed[number]);
        assert_eq!(
            number_of(&frame) as usize,
            number,
            "seeking to frame {number}"
        );
    }
}

#[test]
fn seeking_works_with_variable_frame_rate() {
    let path = variable_rate_mkv();
    let index = index_of(&path);
    let mut preview = open(&path);
    let mut displayed: Vec<i64> = index.frames().iter().map(|frame| frame.pts).collect();
    displayed.sort_unstable();

    for number in [77_usize, 5, 200, 201, 202] {
        let frame = frame_at(&mut preview, displayed[number]);
        assert_eq!(
            number_of(&frame) as usize,
            number,
            "seeking to frame {number}"
        );
    }
}

#[test]
fn playback_continues_correctly_after_a_seek() {
    let path = h264_mp4();
    let index = index_of(&path);
    let mut preview = open(&path);
    let mut displayed: Vec<i64> = index.frames().iter().map(|frame| frame.pts).collect();
    displayed.sort_unstable();

    assert_eq!(number_of(&frame_at(&mut preview, displayed[100])), 100);
    for wanted in 101..130 {
        match preview.next_step(None).expect("decoding works") {
            DecodeStep::Frame(frame) => assert_eq!(number_of(&frame), wanted),
            other => panic!("expected frame {wanted}, got {other:?}"),
        }
    }
}

#[test]
fn seeking_works_again_after_the_video_ends() {
    let path = h264_mp4();
    let index = index_of(&path);
    let mut preview = open(&path);
    let mut displayed: Vec<i64> = index.frames().iter().map(|frame| frame.pts).collect();
    displayed.sort_unstable();

    assert_eq!(number_of(&frame_at(&mut preview, displayed[299])), 299);
    while !matches!(
        preview.next_step(None).expect("decoding works"),
        DecodeStep::End
    ) {}

    assert_eq!(number_of(&frame_at(&mut preview, displayed[12])), 12);
}

#[test]
fn large_video_is_reduced_for_preview() {
    let mut preview = VideoPreview::open(&h264_mp4(), 160, 90).expect("the preview opens");

    match preview.next_step(None).expect("decoding works") {
        DecodeStep::Frame(frame) => {
            assert_eq!((frame.width, frame.height), (160, 90));
            assert_eq!(frame.rgba.len(), 160 * 90 * 4);
        }
        other => panic!("expected a frame, got {other:?}"),
    }
}

#[test]
fn colours_are_decoded_with_the_right_standard() {
    let path = bt709_color_clip();
    let mut preview = open(&path);

    let DecodeStep::Frame(frame) = preview.next_step(None).expect("decoding works") else {
        panic!("expected a frame");
    };

    let pixel = frame.width as usize * 4 * (frame.height as usize / 2) + 40;
    let [r, g, b] = [
        frame.rgba[pixel],
        frame.rgba[pixel + 1],
        frame.rgba[pixel + 2],
    ];
    let close = |value: u8, wanted: u8| value.abs_diff(wanted) <= 8;
    assert!(
        close(r, 0x30) && close(g, 0x80) && close(b, 0xC0),
        "expected about #3080C0, got #{r:02X}{g:02X}{b:02X}"
    );
}

fn all_chunks(preview: &mut AudioPreview) -> Vec<AudioChunk> {
    let mut chunks = Vec::new();
    loop {
        match preview.next_step().expect("decoding works") {
            AudioStep::Chunk(chunk) => chunks.push(chunk),
            AudioStep::Pending => {}
            AudioStep::End => return chunks,
        }
    }
}

#[test]
fn audio_decodes_every_track_to_stereo_at_the_requested_rate() {
    let mut preview =
        AudioPreview::open(&b_frames_two_tracks_mkv(), 44_100).expect("the audio opens");
    assert_eq!(preview.track_count(), 2);

    let chunks = all_chunks(&mut preview);

    for track in 0..2 {
        let samples: usize = chunks
            .iter()
            .filter(|chunk| chunk.track == track)
            .map(|chunk| chunk.samples.len())
            .sum();
        let seconds = samples as f64 / 2.0 / 44_100.0;
        assert!(
            (seconds - 10.0).abs() < 0.1,
            "track {track} lasted {seconds}s"
        );
    }
    assert_eq!(preview.finished_tracks(), [0, 1]);
}

#[test]
fn audio_raised_to_a_higher_rate_joins_up_and_stays_in_time() {
    const RATE: usize = 48_000;
    let mut preview = AudioPreview::open(&beeps_44k_m4a(), RATE as u32).expect("the audio opens");

    let chunks = all_chunks(&mut preview);

    // Each block starts where the last ended. The mix fills a gap over 32 frames with silence,
    // heard as crackle, and lets a smaller one through with the sound out of place.
    for pair in chunks.windows(2) {
        let end = pair[0].start_frame + (pair[0].samples.len() / 2) as i64;
        let gap = pair[1].start_frame - end;
        assert!(gap.abs() <= 2, "a gap of {gap} frames at frame {end}");
    }
    let mut heard = vec![0.0f32; RATE * 11];
    for chunk in &chunks {
        for (offset, left) in chunk.samples.iter().step_by(2).enumerate() {
            heard[chunk.start_frame as usize + offset] = *left;
        }
    }
    let total: usize = chunks.iter().map(|chunk| chunk.samples.len() / 2).sum();
    let seconds = total as f64 / RATE as f64;
    assert!((seconds - 10.0).abs() < 0.05, "lasted {seconds}s");
    // Each beep starts on its second, not later and later through the file.
    for second in 1..10 {
        let from = second * RATE - RATE / 4;
        let onset = from
            + heard[from..]
                .iter()
                .position(|sample| sample.abs() > 0.1)
                .expect("the beep is heard");
        let late = onset as f64 / RATE as f64 - second as f64;
        assert!(
            late.abs() < 0.005,
            "the beep at {second}s came {late}s late"
        );
    }
}

/// Where each beep starts, in seconds, put together from blocks at their own places.
fn beep_starts(chunks: &[AudioChunk], rate: u32) -> Vec<f64> {
    let mut heard = vec![0.0f32; rate as usize * 6];
    for chunk in chunks {
        for (offset, frame) in chunk.samples.chunks(2).enumerate() {
            if let Ok(place) = usize::try_from(chunk.start_frame + offset as i64) {
                heard[place] = frame[0];
            }
        }
    }
    let mut starts: Vec<f64> = Vec::new();
    for (place, sample) in heard.iter().enumerate() {
        let time = place as f64 / f64::from(rate);
        // An encoder can leave a faint echo just before a sudden sound, which isn't its start.
        if sample.abs() > 0.2 && starts.last().is_none_or(|last| time - last > 0.5) {
            starts.push(time);
        }
    }
    starts
}

#[test]
fn sound_that_changes_part_way_carries_on_in_time() {
    for sounds in [
        [("5.1", 48_000), ("stereo", 48_000)],
        [("stereo", 48_000), ("5.1", 48_000)],
        [("stereo", 48_000), ("stereo", 44_100)],
        [("mono", 44_100), ("5.1", 48_000)],
    ] {
        let input = changing_sound_ts("aac", sounds);
        for rate in [48_000, 44_100] {
            let mut preview = AudioPreview::open(&input, rate).expect("the audio opens");

            let starts = beep_starts(&all_chunks(&mut preview), rate);

            assert_eq!(starts.len(), 4, "{sounds:?} at {rate}: {starts:?}");
            // The file itself has its first half 0.02 s late, because a time can't be below zero.
            for (found, wanted) in starts.iter().zip([starts[0], starts[0] + 1.0, 2.0, 3.0]) {
                assert!(
                    (found - wanted).abs() < 0.005,
                    "{sounds:?} at {rate}: {starts:?}"
                );
            }
            assert!(starts[0] < 0.03, "{sounds:?} at {rate}: {starts:?}");
        }
    }
}

#[test]
fn no_sound_goes_missing_where_it_changes() {
    // This format keeps every sample, so its two halves meet exactly.
    let input = changing_sound_ts("s302m", [("stereo", 48_000), ("5.1", 48_000)]);
    let mut preview = AudioPreview::open(&input, 44_100).expect("the audio opens");

    let chunks = all_chunks(&mut preview);

    for pair in chunks.windows(2) {
        let end = pair[0].start_frame + (pair[0].samples.len() / 2) as i64;
        let gap = pair[1].start_frame - end;
        assert!(gap.abs() <= 2, "a gap of {gap} frames at frame {end}");
    }
    let frames: usize = chunks.iter().map(|chunk| chunk.samples.len() / 2).sum();
    let seconds = frames as f64 / 44_100.0;
    assert!((seconds - 4.0).abs() < 0.01, "lasted {seconds}s");
}

#[test]
fn audio_seeking_lands_at_the_right_time() {
    let mut preview = AudioPreview::open(&h264_mp4(), 48_000).expect("the audio opens");

    preview.seek(5.0).expect("seeking works");
    let first = loop {
        match preview.next_step().expect("decoding works") {
            AudioStep::Chunk(chunk) => break chunk,
            AudioStep::Pending => {}
            AudioStep::End => panic!("the audio ended early"),
        }
    };

    let seconds = first.start_frame as f64 / 48_000.0;
    assert!((4.0..=5.1).contains(&seconds), "landed at {seconds}s");
}

#[test]
fn a_video_with_no_audio_reports_no_tracks() {
    let mut preview = AudioPreview::open(&variable_rate_mkv(), 48_000).expect("the audio opens");

    assert_eq!(preview.track_count(), 0);
    assert!(matches!(
        preview.next_step().expect("decoding works"),
        AudioStep::End
    ));
    preview.seek(1.0).expect("seeking does nothing");
}

/// A copy of a file under a name holding half an emoji, which Windows allows and UTF-8 can't
/// write.
fn with_a_broken_name(source: &Path, name: &str) -> PathBuf {
    let mut broken = OsString::from(format!("out-{name}-"));
    broken.push(OsString::from_wide(&[0xD83D]));
    broken.push(".");
    broken.push(source.extension().expect("it has an extension"));
    let path = output_dir().join(broken);
    std::fs::copy(source, &path).expect("Windows allows the name");
    assert!(path.to_str().is_none());
    path
}

#[test]
fn a_file_whose_name_isnt_unicode_plays_like_any_other() {
    for (name, source) in [
        ("broken-mp4", h264_mp4()),
        ("broken-mkv", b_frames_two_tracks_mkv()),
    ] {
        let path = with_a_broken_name(&source, name);
        let expected = MediaInfo {
            path: path.clone(),
            ..probe(&source).expect("the original opens")
        };
        assert_eq!(probe(&path).expect("it opens"), expected);

        let frames = index_of(&path);
        assert_eq!(frames.frames(), index_of(&source).frames());
        let mut displayed: Vec<i64> = frames.frames().iter().map(|frame| frame.pts).collect();
        displayed.sort_unstable();
        let mut preview = open(&path);
        for number in [0_usize, 299, 45, 150] {
            let frame = frame_at(&mut preview, displayed[number]);
            assert_eq!(number_of(&frame) as usize, number, "seeking to {number}");
        }

        let mut sound = AudioPreview::open(&path, 48_000).expect("its sound opens");
        let first = loop {
            match sound.next_step().expect("its sound decodes") {
                AudioStep::Pending => {}
                step => break step,
            }
        };
        assert!(matches!(first, AudioStep::Chunk(_)));
        assert_eq!(
            read_details(&path).expect("its details can be read"),
            read_details(&source).expect("the original's can too")
        );
        assert!(read_cover(&path).expect("it can be looked at").is_none());

        drop((preview, sound));
        std::fs::remove_file(&path).expect("nothing holds on to it");
    }
}

/// FFmpeg isn't told such a file's name, so its ending can't help say what the file is.
#[test]
fn every_kind_of_file_is_known_without_its_name() {
    let source = h264_mp4();
    for (extension, options) in [
        ("mp3", "-vn -c:a libmp3lame"),
        ("wav", "-vn"),
        ("flac", "-vn"),
        ("aac", "-vn -c:a aac"),
        ("ogg", "-vn -c:a libvorbis"),
        ("opus", "-vn -c:a libopus"),
        ("wma", "-vn"),
        ("aiff", "-vn"),
        ("ts", "-c copy"),
        ("m2ts", "-c copy"),
        ("avi", "-c copy"),
        ("flv", "-c copy"),
        ("mov", "-c copy"),
        ("wmv", "-c:v wmv2 -c:a wmav2"),
        ("webm", "-vn -c:a libopus"),
    ] {
        let named = output_path("named", extension);
        let made = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&source)
            .args(["-t", "2"])
            .args(options.split(' '))
            .arg(&named)
            .status()
            .expect("ffmpeg is on PATH");
        assert!(made.success(), "{extension}");
        let path = with_a_broken_name(&named, "kind");
        let expected = MediaInfo {
            path: path.clone(),
            ..probe(&named).expect("the original opens")
        };
        assert_eq!(probe(&path).expect("it opens"), expected, "{extension}");
        std::fs::remove_file(&path).expect("nothing holds on to it");
    }
}

#[test]
fn a_name_that_isnt_unicode_is_never_a_crash() {
    let damaged = output_path("damaged-source", "mp4");
    std::fs::write(&damaged, b"not a video").expect("it can be written");
    let path = with_a_broken_name(&damaged, "damaged");
    assert!(probe(&path).is_err());
    assert!(read_still(&path).is_err());
    assert!(scan_frames(&path, &AtomicBool::new(false), |_| {}).is_err());
    assert!(VideoPreview::open(&path, 320, 180).is_err());

    // Nothing can be written under one, and what is there already stays.
    assert!(SoundFile::create(&path, &[]).is_err());
    assert_eq!(std::fs::read(&path).expect("it is there"), b"not a video");
    std::fs::remove_file(&path).expect("nothing holds on to it");
}

#[test]
fn sound_whose_clock_starts_late_is_heard_from_zero_to_the_end_of_the_file() {
    for (codec, extension) in [
        ("aac", "ts"),
        ("ac3", "mts"),
        ("ac3", "m2ts"),
        ("aac", "m4a"),
        ("libmp3lame", "mp3"),
    ] {
        let path = beeps_to_the_end(codec, extension);
        let length = probe(&path).expect("it can be read").duration.as_seconds();
        assert!((length - 5.0).abs() < 0.05, "{extension} is {length} s");
        let details = read_details(&path).expect("it can be read");
        assert_eq!(details.duration.as_seconds(), length, "{extension}");

        let mut preview = AudioPreview::open(&path, 48_000).expect("the audio opens");
        let starts = beep_starts(&all_chunks(&mut preview), 48_000);
        assert_eq!(starts.len(), 6, "{extension}: {starts:?}");
        for (found, wanted) in starts.iter().zip([0.0, 1.0, 2.0, 3.0, 4.0, 4.8]) {
            assert!((found - wanted).abs() < 0.03, "{extension}: {starts:?}");
        }

        // Moving to a moment goes by the same clock.
        preview.seek(3.5).expect("seeking works");
        let chunks = all_chunks(&mut preview);
        let first = chunks[0].start_frame as f64 / 48_000.0;
        assert!((1.0..=3.6).contains(&first), "{extension}: from {first} s");
        let starts = beep_starts(&chunks, 48_000);
        let last = starts.last().expect("it beeps");
        assert!((last - 4.8).abs() < 0.03, "{extension}: {starts:?}");

        let shape = read_sound_shape(&path, &AtomicBool::new(false), |_| {})
            .expect("the sound can be read")
            .expect("it was not cancelled");
        for (from, to, loud) in [(0.0, 0.05, true), (0.3, 0.9, false), (4.85, 4.95, true)] {
            let peak = shape.peak_between(seconds(from), seconds(to));
            assert_eq!(peak > 0.5, loud, "{extension}: {peak} at {from} s");
        }
    }
}

#[test]
fn a_videos_sound_keeps_the_clock_its_picture_goes_by() {
    let path = output_path("picture-and-sound", "ts");
    let status = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(h264_mp4())
        .args(["-c", "copy"])
        .arg(&path)
        .status()
        .expect("ffmpeg is on PATH");
    assert!(status.success());
    let begins = match open(&path).next_step(None).expect("it plays") {
        DecodeStep::Frame(frame) => frame.time.as_seconds(),
        other => panic!("{other:?}"),
    };
    assert!(begins > 1.0, "the picture starts at {begins} s");

    let mut preview = AudioPreview::open(&path, 48_000).expect("the audio opens");
    let first = all_chunks(&mut preview)[0].start_frame as f64 / 48_000.0;

    assert!((first - begins).abs() < 0.1, "{first} and {begins}");
}
