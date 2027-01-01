use super::*;
use crate::test_folders::test_folder;
use std::{path::PathBuf, process::Command};

fn folder() -> PathBuf {
    let folder = test_folder("bareclip-sound-cut-tests").join(std::process::id().to_string());
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// Three seconds of a sweeping tone at 48 kHz in stereo, so every moment differs.
fn sound(name: &str, codec: &[&str]) -> PathBuf {
    let path = folder().join(name);
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg("aevalsrc='sin(2*PI*(200+300*t)*t)|cos(2*PI*(150+200*t)*t)':s=48000:d=3")
        .args(codec)
        .arg(&path)
        .status()
        .expect("ffmpeg is on PATH");
    assert!(status.success());
    path
}

/// Every sample of a file, decoded by FFmpeg as 16-bit stereo.
fn samples(path: &Path) -> Vec<i16> {
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-f", "s16le", "-ac", "2", "-ar", "48000", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    output
        .stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect()
}

fn length(path: &Path) -> f64 {
    crate::probe(path).unwrap().duration.as_seconds()
}

fn range(start: f64, end: f64) -> TimeRange {
    TimeRange {
        start: Ticks::from_seconds(start),
        end: Ticks::from_seconds(end),
    }
}

fn cut_to(input: &Path, name: &str, start: f64, end: f64) -> (PathBuf, SoundCut) {
    let output = folder().join(name);
    let how = cut_sound(
        input,
        &output,
        range(start, end),
        &AtomicBool::new(false),
        &|_| {},
    )
    .unwrap();
    (output, how)
}

#[test]
fn wav_and_aiff_are_cut_to_the_exact_sample() {
    for (name, codec) in [
        ("tone.wav", &["-c:a", "pcm_s16le"][..]),
        ("tone.aiff", &["-c:a", "pcm_s16be"][..]),
    ] {
        let original = sound(name, codec);
        let (cut, how) = cut_to(&original, &format!("cut-{name}"), 0.5, 1.25);
        assert_eq!(how, SoundCut::Exact, "{name}");
        let whole = samples(&original);
        let kept = samples(&cut);
        assert_eq!(kept.len(), 36_000 * 2, "{name}: exactly 0.75 s");
        assert_eq!(
            kept,
            whole[24_000 * 2..60_000 * 2],
            "{name}: every sample unchanged"
        );
    }
}

#[test]
fn flac_is_cut_to_the_exact_sample() {
    let original = sound("tone.flac", &["-c:a", "flac"]);
    let (cut, how) = cut_to(&original, "cut.flac", 0.5, 1.25);
    assert_eq!(how, SoundCut::Exact);
    let whole = samples(&original);
    let kept = samples(&cut);
    assert_eq!(kept.len(), 36_000 * 2);
    assert_eq!(kept, whole[24_000 * 2..60_000 * 2]);
}

#[test]
fn mp3_aac_and_opus_are_copied_to_within_a_packet_of_each_end() {
    for (name, codec, packet) in [
        (
            "tone.mp3",
            &["-c:a", "libmp3lame", "-ar", "48000"][..],
            1152.0 / 48000.0,
        ),
        ("tone.m4a", &["-c:a", "aac"][..], 1024.0 / 48000.0),
        ("tone.aac", &["-c:a", "aac"][..], 1024.0 / 48000.0),
        ("tone.opus", &["-c:a", "libopus"][..], 0.02),
        ("tone.ogg", &["-c:a", "libvorbis"][..], 0.03),
        ("tone.wma", &["-c:a", "wmav2"][..], 2048.0 / 48000.0),
        ("tone.mka", &["-c:a", "libopus"][..], 0.02),
    ] {
        let original = sound(name, codec);
        let (cut, how) = cut_to(&original, &format!("cut-{name}"), 0.8, 2.0);
        assert_eq!(how, SoundCut::Packets, "{name}");
        let kept = length(&cut);
        // It covers both ends, with at most a packet more at each, plus what the format adds
        // to the start for its decoder to settle.
        assert!(
            kept >= 1.2 - 0.001 && kept <= 1.2 + 2.0 * packet + 0.06,
            "{name}: {kept} s"
        );
        let heard = samples(&cut);
        let loud = heard
            .iter()
            .map(|sample| i32::from(*sample).abs())
            .max()
            .unwrap();
        assert!(loud > 10_000, "{name}: the sound is there");
    }
}

#[test]
fn a_cancelled_or_impossible_cut_leaves_no_file() {
    let original = sound("cancel.wav", &["-c:a", "pcm_s16le"]);
    let output = folder().join("cancelled.wav");
    let result = cut_sound(
        &original,
        &output,
        range(0.5, 1.0),
        &AtomicBool::new(true),
        &|_| {},
    );
    assert!(matches!(result, Err(MediaError::Cancelled)));
    assert!(!output.exists());

    let result = cut_sound(
        &original,
        &original,
        range(0.5, 1.0),
        &AtomicBool::new(false),
        &|_| {},
    );
    assert!(matches!(result, Err(MediaError::SameInputAndOutput)));
    assert!(original.exists(), "the original is untouched");
}

/// A folder of its own holding a sound to cut, and a file already where the cut is to go.
fn cut_over_a_file(name: &str, original: &Path) -> (PathBuf, PathBuf) {
    let folder = folder().join(name);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let output = folder.join(format!(
        "best.{}",
        original.extension().unwrap().to_string_lossy()
    ));
    std::fs::write(&output, b"already here").unwrap();
    (folder, output)
}

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn assert_as_it_was(folder: &Path, output: &Path) {
    assert_eq!(std::fs::read(output).unwrap(), b"already here");
    let only = output.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(names_in(folder), [only], "nothing else is left behind");
}

#[test]
fn cancelling_keeps_the_file_being_replaced() {
    let original = sound("cancel-over.wav", &["-c:a", "pcm_s16le"]);
    let (folder, output) = cut_over_a_file("cancel-over", &original);
    // Straight away, and once some of the sound has been written.
    for at_once in [true, false] {
        let cancel = AtomicBool::new(at_once);
        let result = cut_sound(&original, &output, range(0.5, 2.5), &cancel, &|_| {
            cancel.store(true, Ordering::Relaxed);
        });
        assert!(matches!(result, Err(MediaError::Cancelled)), "{result:?}");
        assert_as_it_was(&folder, &output);
    }
}

#[test]
fn a_cut_that_fails_keeps_the_file_being_replaced() {
    let cut = |input: &Path, output: &Path, end: f64| {
        cut_sound(
            input,
            output,
            range(0.5, end),
            &AtomicBool::new(false),
            &|_| {},
        )
    };
    let original = sound("fail-over.mka", &["-c:a", "flac"]);
    let (folder, output) = cut_over_a_file("fail-over", &original);

    // Nothing is written when the sound can't be opened or the kind can't be written.
    let missing = folder.join("missing.mka");
    assert!(cut(&missing, &output, 2.5).is_err());
    assert_as_it_was(&folder, &output);
    let (other_folder, unknown) = cut_over_a_file("fail-over-kind", Path::new("a.xyz"));
    assert!(cut(&original, &unknown, 2.5).is_err());
    assert_as_it_was(&other_folder, &unknown);

    // Damage in the middle stops it partway.
    let mut bytes = std::fs::read(&original).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle..middle + 20_000].fill(0);
    let damaged = self::folder().join("fail-over-damaged.mka");
    std::fs::write(&damaged, bytes).unwrap();
    let written = std::cell::Cell::new(0.0_f32);
    let result = cut_sound(
        &damaged,
        &output,
        range(0.5, 2.5),
        &AtomicBool::new(false),
        &|share| written.set(written.get().max(share)),
    );
    assert!(result.is_err(), "{result:?}");
    assert!(written.get() > 0.1, "some of it had been written");
    assert_as_it_was(&folder, &output);
}

#[test]
fn a_cut_that_cannot_take_the_name_keeps_the_file_that_has_it() {
    use std::os::windows::fs::OpenOptionsExt;
    let original = sound("held-over.wav", &["-c:a", "pcm_s16le"]);
    let (folder, output) = cut_over_a_file("held-over", &original);
    // Open in another program that lets nobody replace it.
    let held = std::fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&output)
        .unwrap();
    let result = cut_sound(
        &original,
        &output,
        range(0.5, 1.0),
        &AtomicBool::new(false),
        &|_| {},
    );
    drop(held);
    assert!(matches!(result, Err(MediaError::Io(_))), "{result:?}");
    assert_as_it_was(&folder, &output);
}

#[test]
fn a_cut_replaces_the_file_and_leaves_others_named_partial_alone() {
    let original = sound("partial-over.wav", &["-c:a", "pcm_s16le"]);
    let (folder, output) = cut_over_a_file("partial-over", &original);
    let others = ["best.partial 2.wav", "best.partial.wav"];
    for other in others {
        std::fs::write(folder.join(other), b"somebody's").unwrap();
    }
    for cancelled in [true, false] {
        let result = cut_sound(
            &original,
            &output,
            range(0.5, 1.0),
            &AtomicBool::new(cancelled),
            &|_| {},
        );
        assert_eq!(result.is_err(), cancelled);
        for other in others {
            assert_eq!(std::fs::read(folder.join(other)).unwrap(), b"somebody's");
        }
        assert_eq!(names_in(&folder), [others[0], others[1], "best.wav"]);
    }
    assert_eq!(samples(&output).len(), 24_000 * 2);
}

#[test]
fn a_stretch_with_no_sound_is_refused_rather_than_saved_empty() {
    for (name, codec) in [
        ("short.wav", &["-c:a", "pcm_s16le"][..]),
        ("short.flac", &["-c:a", "flac"][..]),
    ] {
        let original = sound(name, codec);
        let (folder, output) = cut_over_a_file(&format!("empty-{name}"), &original);
        let result = cut_sound(
            &original,
            &output,
            range(5.0, 6.0),
            &AtomicBool::new(false),
            &|_| {},
        );
        assert!(matches!(result, Err(MediaError::Render(_))), "{result:?}");
        assert_as_it_was(&folder, &output);
    }
}

/// Where `kept` starts in `whole`, in seconds, going by a tenth of a second from its middle and
/// looking up to 0.2 s either side of `near`.
fn place_of(kept: &[i16], whole: &[i16], near: f64) -> f64 {
    const WINDOW: usize = 4_800 * 2;
    let from = kept.len() / 4 * 2;
    let window = &kept[from..from + WINDOW];
    let middle = (near * 48_000.0) as usize + from / 2;
    let (_, at) = (middle - 9_600..middle + 9_600)
        .map(|at| {
            let apart: u64 = (0..WINDOW)
                .step_by(26)
                .map(|step| u64::from(whole[at * 2 + step].abs_diff(window[step])))
                .sum();
            (apart, at)
        })
        .min()
        .unwrap();
    (at as f64 - (from / 2) as f64) / 48_000.0
}

#[test]
fn video_kinds_holding_only_sound_are_cut_where_asked_and_play_from_zero() {
    const PCM: &str = "pcm_s16le";
    for (kind, codec, how) in [
        ("mp4", "aac", SoundCut::Packets),
        ("mp4", "libopus", SoundCut::Packets),
        ("mp4", "libvorbis", SoundCut::Packets),
        ("mp4", "alac", SoundCut::Packets),
        ("mp4", "ac3", SoundCut::Packets),
        ("mp4", PCM, SoundCut::Exact),
        ("mp4", "flac", SoundCut::Exact),
        ("m4v", "aac", SoundCut::Packets),
        ("mov", "aac", SoundCut::Packets),
        ("mov", "alac", SoundCut::Packets),
        ("mov", "pcm_s24le", SoundCut::Exact),
        ("mkv", "aac", SoundCut::Packets),
        ("mkv", "libopus", SoundCut::Packets),
        ("mkv", "libvorbis", SoundCut::Packets),
        ("mkv", "alac", SoundCut::Packets),
        ("mkv", "ac3", SoundCut::Packets),
        ("mkv", PCM, SoundCut::Packets),
        ("mkv", "flac", SoundCut::Exact),
        ("webm", "libopus", SoundCut::Packets),
        ("webm", "libvorbis", SoundCut::Packets),
        ("3gp", "aac", SoundCut::Packets),
        ("flv", "aac", SoundCut::Packets),
        ("wmv", "wmav2", SoundCut::Packets),
        ("ts", "aac", SoundCut::Packets),
        ("mts", "ac3", SoundCut::Packets),
        ("m2ts", "ac3", SoundCut::Packets),
        ("avi", "ac3", SoundCut::Packets),
        ("avi", "libmp3lame", SoundCut::Packets),
        ("avi", PCM, SoundCut::Exact),
    ] {
        let name = format!("only-{codec}.{kind}");
        let original = sound(&name, &["-c:a", codec]);
        // A transport stream's clock starts 1.4 s in, and is what the player shows.
        let late = if kind.ends_with("ts") { 1.4 } else { 0.0 };
        let written = if kind == "avi" { "mka" } else { kind };
        let (cut, did) = cut_to(
            &original,
            &format!("cut-{name}.{written}"),
            0.8 + late,
            2.0 + late,
        );
        assert_eq!(did, how, "{name}");
        let input = format::input(&cut).unwrap();
        // SAFETY: the context is live, and this reads one plain integer field.
        let begins =
            unsafe { (*input.as_ptr()).start_time } as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE);
        // Matroska notes how long the encoder took to settle, up to one packet.
        assert!((0.0..0.03).contains(&begins), "{name} begins at {begins} s");
        let (kept, whole) = (samples(&cut), samples(&original));
        let heard = kept.len() as f64 / 2.0 / 48_000.0;
        // An ALAC packet is the longest, at 85 ms.
        let packet = if codec == "alac" { 0.086 } else { 0.043 };
        assert!(
            (1.2 - 0.05..1.2 + 2.0 * packet).contains(&heard),
            "{name}: {heard} s"
        );
        let long = length(&cut);
        assert!(
            (long - heard).abs() < 0.06,
            "{name}: {long} s for {heard} s"
        );
        let place = place_of(&kept, &whole, 0.8);
        assert!((place - 0.8).abs() <= packet, "{name} is from {place} s");
        if how == SoundCut::Exact {
            assert!((heard - 1.2).abs() < 0.001, "{name}: {heard} s");
            assert!((place - 0.8).abs() < 0.001, "{name} is from {place} s");
        }
    }
}

/// A minute of uncompressed sound in packets of 1024 samples.
fn minute(name: &str) -> PathBuf {
    let path = folder().join(name);
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
        .args(["-i", "sine=frequency=440:sample_rate=48000:duration=60"])
        .args(["-af", "asetnsamples=1024", "-c:a", "pcm_s16le"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    path
}

/// Matroska rounds each packet's time to a millisecond, which must not add up over a long file.
#[test]
fn uncompressed_sound_in_matroska_stays_in_time() {
    for kind in ["mkv", "mka"] {
        let original = minute(&format!("long.{kind}"));
        let (cut, how) = cut_to(&original, &format!("cut-long.{kind}"), 5.0, 55.0);
        assert_eq!(how, SoundCut::Packets, "{kind}");
        let long = length(&cut);
        assert!((long - 50.0).abs() < 0.06, "{kind}: {long} s");
        for file in [original, cut] {
            std::fs::remove_file(file).expect("nothing holds on to it");
        }
    }
}

#[test]
fn an_avi_trimmed_into_an_mka_can_be_trimmed_again() {
    let original = minute("long.avi");
    let (once, how) = cut_to(&original, "once.mka", 1.0, 59.0);
    assert_eq!(how, SoundCut::Exact);
    let long = length(&once);
    assert!((long - 58.0).abs() < 0.01, "{long} s");
    let (twice, _) = cut_to(&once, "twice.mka", 4.0, 54.0);
    let long = length(&twice);
    assert!((long - 50.0).abs() < 0.06, "{long} s");
    for file in [original, once, twice] {
        std::fs::remove_file(file).expect("nothing holds on to it");
    }
}

/// What is heard on each track, from the file's zero, as 16-bit stereo at 48 kHz.
fn heard_on_each_track(path: &Path) -> Vec<Vec<i16>> {
    let mut preview = crate::AudioPreview::open(path, 48_000).unwrap();
    let mut heard = vec![Vec::new(); preview.track_count()];
    loop {
        match preview.next_step().unwrap() {
            crate::AudioStep::Chunk(chunk) => {
                let track = &mut heard[chunk.track];
                let mut start = usize::try_from(chunk.start_frame * 2).unwrap_or(0);
                // Matroska's times are rounded to a millisecond, and the mix joins blocks that
                // near each other.
                if start.abs_diff(track.len()) <= 48 * 2 {
                    start = track.len();
                }
                track.resize(start, 0);
                track.extend(
                    chunk
                        .samples
                        .iter()
                        .map(|sample| (sample * 32_767.0) as i16),
                );
            }
            crate::AudioStep::Pending => {}
            crate::AudioStep::End => return heard,
        }
    }
}

#[test]
fn every_sound_track_is_kept_and_stays_in_time_with_the_others() {
    for (name, codecs) in [
        ("tracks.mp4", ["aac", "libopus", "pcm_s16le"]),
        ("tracks.mov", ["alac", "aac", "pcm_s16le"]),
        ("tracks.m4a", ["aac", "alac", "aac"]),
        ("tracks.mkv", ["libopus", "flac", "pcm_s16le"]),
        ("tracks.mka", ["flac", "aac", "libvorbis"]),
        ("tracks.ts", ["aac", "ac3", "mp2"]),
        ("tracks.avi", ["pcm_s16le", "libmp3lame", "ac3"]),
    ] {
        let original = sound(
            name,
            &[
                "-map",
                "0:a",
                "-map",
                "0:a",
                "-map",
                "0:a",
                "-c:a:0",
                codecs[0],
                "-c:a:1",
                codecs[1],
                "-c:a:2",
                codecs[2],
                "-metadata:s:a:0",
                "language=eng",
                "-metadata:s:a:1",
                "language=fra",
                "-disposition:a:0",
                "0",
                "-disposition:a:1",
                "default",
            ],
        );
        let late = if name.ends_with("ts") { 1.4 } else { 0.0 };
        let output = if name.ends_with("avi") {
            "cut-tracks.avi.mka".to_owned()
        } else {
            format!("cut-{name}")
        };
        let (cut, how) = cut_to(&original, &output, 0.8 + late, 2.0 + late);
        assert_eq!(how, SoundCut::Packets, "{name}");

        let (before, after) = (
            crate::probe(&original).unwrap().audio,
            crate::probe(&cut).unwrap().audio,
        );
        let kinds = |tracks: &[crate::AudioInfo]| -> Vec<(String, Option<String>)> {
            tracks
                .iter()
                .map(|track| (track.codec.clone(), track.language.clone()))
                .collect()
        };
        assert_eq!(after.len(), 3, "{name}");
        assert_eq!(kinds(&after), kinds(&before), "{name}");
        // Matroska and MP4 both say which track plays by default.
        if !name.ends_with("ts") && !name.ends_with("avi") {
            let chosen: Vec<bool> = format::input(&cut)
                .unwrap()
                .streams()
                .map(|stream| {
                    stream
                        .disposition()
                        .contains(format::stream::Disposition::DEFAULT)
                })
                .collect();
            assert_eq!(chosen, [false, true, false], "{name}");
        }

        let (whole, kept) = (heard_on_each_track(&original), heard_on_each_track(&cut));
        let places: Vec<f64> = kept
            .iter()
            .zip(&whole)
            .map(|(kept, whole)| place_of(kept, whole, 0.8 + late))
            .collect();
        for (track, place) in places.iter().enumerate() {
            assert!(
                (place - 0.8 - late).abs() < 0.09,
                "{name} track {track} is from {place} s"
            );
            assert!(
                (place - places[0]).abs() < 0.002,
                "{name}: the tracks are out of time, {places:?}"
            );
            let long = kept[track].len() as f64 / 2.0 / 48_000.0;
            assert!((1.19..1.38).contains(&long), "{name} track {track}: {long}");
        }
    }
}

#[test]
fn sound_a_kind_cannot_hold_is_refused_and_leaves_nothing() {
    let original = sound("refused.mkv", &["-c:a", "libmp3lame"]);
    let (folder, output) = cut_over_a_file("refused", Path::new("a.webm"));
    let result = cut_sound(
        &original,
        &output,
        range(0.5, 1.0),
        &AtomicBool::new(false),
        &|_| {},
    );
    assert!(result.is_err());
    assert_as_it_was(&folder, &output);
}
