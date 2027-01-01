//! Wording shown to the user.

use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

use bareclip_core::{
    canvas::{BLACK, Colour},
    project,
    splice::CutMode,
    time::{Ticks, format_timecode},
};
use bareclip_export::{FullPlan, FullReport, ProjectReport};
use bareclip_media::{AudioInfo, ExportReport, MediaInfo, Quality, VideoFormat};

pub const VIDEO_EXTENSIONS: [&str; 12] = [
    "mp4", "mkv", "mov", "webm", "avi", "ts", "m4v", "wmv", "flv", "3gp", "mts", "m2ts",
];
/// Sound with no picture. The player opens all of it on a double-click.
pub const AUDIO_EXTENSIONS: [&str; 10] = [
    "mp3", "wav", "flac", "m4a", "aac", "ogg", "opus", "wma", "aiff", "mka",
];
/// Videos the player opens on a double-click. Not `ts`, which TypeScript uses too.
pub const PLAYER_VIDEO_EXTENSIONS: [&str; 11] = [
    "mp4", "mkv", "mov", "webm", "avi", "m4v", "wmv", "flv", "3gp", "mts", "m2ts",
];

/// Whether the player opens this kind of file, going by its extension in any case.
pub fn is_playable(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            let extension = extension.to_ascii_lowercase();
            PLAYER_VIDEO_EXTENSIONS
                .iter()
                .chain(&AUDIO_EXTENSIONS)
                .any(|known| *known == extension)
        })
}

/// Where the player saves the picture at a moment: beside the video, named after it and the
/// time, such as `Clip 0-13.70.png`, with a number added if that is taken. Windows doesn't
/// allow colons in names, so the time uses dashes.
pub fn picture_file_name(video: &Path, time: Ticks) -> PathBuf {
    let folder = video.parent().unwrap_or(Path::new(""));
    let stem = video.file_stem().map_or_else(
        || "Picture".to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let base = format!("{stem} {}", format_timecode(time).replace(':', "-"));
    let mut path = folder.join(format!("{base}.png"));
    let mut number = 2;
    while path.exists() {
        path = folder.join(format!("{base} ({number}).png"));
        number += 1;
    }
    path
}

/// Why the player can't play a file, in plain words.
pub fn unplayable_reason(error: &bareclip_media::MediaError) -> String {
    use bareclip_media::MediaError;
    match error {
        MediaError::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "It isn't there any more. It may have been moved or deleted.".to_owned()
        }
        MediaError::Io(error) => format!("Windows won't let BareClip read it. {error}"),
        MediaError::Ffmpeg(ffmpeg_error) => {
            let said = ffmpeg_error.to_string();
            if said.contains("Invalid data") {
                "It is damaged, or isn't a kind of video or sound BareClip can read.".to_owned()
            } else if said.contains("not found") || said.contains("Decoder") {
                "BareClip can't read the way its picture or sound was made.".to_owned()
            } else {
                error.to_string()
            }
        }
        other => other.to_string(),
    }
}

/// Everything that can be added to a project: videos, sound on its own, and images.
pub const MEDIA_EXTENSIONS: [&str; 28] = [
    "mp4", "mkv", "mov", "webm", "avi", "ts", "m4v", "wmv", "flv", "3gp", "mts", "m2ts", "mp3",
    "wav", "flac", "m4a", "aac", "ogg", "opus", "wma", "aiff", "mka", "jpg", "jpeg", "png", "webp",
    "bmp", "gif",
];

/// What Noise suppression's hint says.
pub const NOISE_SUPPRESSION_HINT: &str = "Quietens steady background noise such as fans, hum and hiss. Made for voices, so it can damage music and game sound.";
/// Why a video's own sound can't have it.
pub const NOISE_SUPPRESSION_ON_VIDEO: &str = "Detach the sound to use this";

/// A project's name as Windows will accept it for a file.
pub fn safe_file_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = replaced.trim().trim_end_matches(['.', ' ']);
    if cleaned.is_empty() {
        return project::DEFAULT_NAME.to_owned();
    }
    // These stand for devices on Windows, even with a type after them.
    let stem = cleaned.split('.').next().unwrap_or(cleaned).trim_end();
    let reserved = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
        || ["COM", "LPT"].iter().any(|device| {
            stem.len() == 4
                && stem.is_char_boundary(3)
                && stem[..3].eq_ignore_ascii_case(device)
                && matches!(stem.as_bytes()[3], b'1'..=b'9')
        });
    if reserved {
        format!("{cleaned} video")
    } else {
        cleaned.to_owned()
    }
}

/// The file an export is saved as unless the user picks another: named after the project,
/// beside the first video and of the same type. A video type typed into the name isn't doubled.
pub fn default_output_path(project_name: &str, first_video: &Path) -> PathBuf {
    let name = safe_file_name(project_name);
    let typed = name.rsplit_once('.').filter(|(_, typed)| {
        VIDEO_EXTENSIONS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(typed))
    });
    let stem = typed.map_or(name.as_str(), |(stem, _)| stem);
    let stem = if stem.trim().is_empty() {
        project::DEFAULT_NAME
    } else {
        stem
    };
    let extension = first_video
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("mp4");
    first_video.with_file_name(format!("{stem}.{extension}"))
}

pub fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    if value < 1024.0 {
        return format!("{bytes} bytes");
    }
    let mut unit = 0;
    value /= 1024.0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// A length of time for humans, such as `1 min 24 s`.
pub fn short_duration(time: Ticks) -> String {
    let total = time.as_seconds().max(0.0);
    if total < 60.0 {
        return format!("{total:.1} s");
    }
    let whole = total.round() as u64;
    let (hours, minutes, seconds) = (whole / 3600, whole / 60 % 60, whole % 60);
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min {seconds} s")
    }
}

/// How long something took, for showing after it finishes.
pub fn elapsed(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{seconds:.1} seconds")
    } else {
        short_duration(Ticks::from_seconds(seconds))
    }
}

pub fn codec_name(codec: &str) -> String {
    match codec {
        "h264" => "H.264".to_owned(),
        "opus" => "Opus".to_owned(),
        other => other.to_uppercase(),
    }
}

pub fn video_summary(info: &MediaInfo) -> String {
    if info.is_still() {
        return format!(
            "{}, {} x {}",
            image_kind(&info.video.codec),
            info.video.width,
            info.video.height
        );
    }
    format!(
        "{}, {} x {}, {:.2} fps",
        codec_name(&info.video.codec),
        info.video.width,
        info.video.height,
        info.video.frame_rate
    )
}

/// The usual name for a kind of image.
fn image_kind(codec: &str) -> String {
    match codec {
        "mjpeg" => "JPEG".to_owned(),
        other => other.to_uppercase(),
    }
}

pub fn audio_track_summary(position: usize, track: &AudioInfo) -> String {
    let name = track
        .title
        .clone()
        .unwrap_or_else(|| format!("Track {}", position + 1));
    let channels = match track.channels {
        1 => "mono".to_owned(),
        2 => "stereo".to_owned(),
        other => format!("{other} channels"),
    };
    format!("{name}: {}, {channels}", codec_name(&track.codec))
}

/// A clip's length as the timeline shows it, such as `46s` or `1m 30s`. A tenth of a second only
/// matters on something short.
pub fn clip_length(time: Ticks) -> String {
    let total = time.as_seconds().max(0.0);
    if total < 9.95 {
        return format!("{total:.1}s");
    }
    let whole = total.round() as u64;
    let (hours, minutes, seconds) = (whole / 3600, whole / 60 % 60, whole % 60);
    if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// A video's whole length on its card, such as `0:08`, with hours only if it reaches one.
pub fn whole_time(time: Ticks) -> String {
    let timecode = format_timecode(time);
    timecode
        .split('.')
        .next()
        .map_or_else(String::new, str::to_owned)
}

/// A moment to the nearest second, for the labels on the ruler, so a clip starting at 0.97 s doesn't
/// claim to start a whole second before it looks.
pub fn nearest_second(time: Ticks) -> String {
    whole_time(Ticks::from_seconds(time.as_seconds().round()))
}

/// What an export is about to do, in terms of what matters to the user.
pub fn plan_summary(copied: usize, encoded: usize) -> String {
    if encoded == 0 {
        format!("All {copied} frames are copied untouched, so this will be very quick.")
    } else if copied == 0 {
        format!("All {encoded} frames are re-encoded, because they sit between two keyframes.")
    } else {
        format!(
            "{copied} frames are copied untouched and {encoded} around the cuts are re-encoded."
        )
    }
}

/// The warning shown before a video and its clips leave the project.
pub fn remove_warning(name: &str, clips: usize) -> String {
    match clips {
        1 => format!("{name} has 1 clip on the timeline, which will be removed too."),
        count => format!("{name} has {count} clips on the timeline, which will be removed too."),
    }
}

/// The warning shown before a recording is deleted.
pub fn delete_recording_warning(name: &str, clips: usize) -> String {
    let file = format!("{name} will be moved to the Recycle Bin and removed from this project");
    match clips {
        0 => format!("{file}."),
        1 => format!("{file}, with its 1 clip on the timeline."),
        count => format!("{file}, with its {count} clips on the timeline."),
    }
}

/// The warning shown before several videos and their clips leave the project.
pub fn remove_many_warning(videos: usize, clips: usize) -> String {
    match clips {
        1 => {
            format!("These {videos} videos have 1 clip on the timeline, which will be removed too.")
        }
        count => format!(
            "These {videos} videos have {count} clips on the timeline, which will be removed too."
        ),
    }
}

/// The warning shown before exporting a timeline with gaps on it, which show the background.
pub fn gap_warning(gaps: usize, total: Ticks, background: Colour) -> String {
    let length = clip_length(total);
    let picture = if background == BLACK {
        "black picture"
    } else {
        "your background colour"
    };
    match gaps {
        1 => format!("1 gap of {length} will export as {picture} and silence."),
        count => format!("{count} gaps, {length} in total, will export as {picture} and silence."),
    }
}

/// Which version this is, read from the build so that it can't go out of date.
pub fn version_line() -> String {
    format!("Version {}", env!("CARGO_PKG_VERSION"))
}

/// The choice that leaves the graphics chip to BareClip.
pub const AUTOMATIC_GPU: &str = "Automatic";

/// Said when Restart now couldn't open BareClip again, before the reason.
pub const RESTART_FAILED: &str =
    "BareClip couldn't open itself again, so it stays open. Close it and open it to switch chips.";

/// The default microphone choice that follows Windows' own default.
pub const WINDOWS_DEFAULT_MICROPHONE: &str = "Windows default";
/// The switch that records only the chosen window's program.
pub const ONLY_THIS_APPS_SOUND: &str = "Only this app's sound";
/// Said after why one program's sound couldn't be listened to.
pub const ALL_PC_SOUND_INSTEAD: &str = "All PC sound will be recorded instead.";
/// Shown while recording, once the window being recorded, the microphone, the PC's sound or the
/// camera has stopped coming.
pub const WINDOW_CLOSED: &str = "Window closed";
pub const MICROPHONE_LOST: &str = "Microphone lost";
pub const PC_SOUND_LOST: &str = "PC sound lost";
pub const ALL_SOUND_LOST: &str = "All sound lost";
pub const CAMERA_LOST: &str = "Camera lost";
/// Why a voice-over stopped by itself.
pub const VOICE_OVER_LOST: &str = "The microphone stopped being heard. It may have been unplugged.";

/// Said of a recording that ended early and can't be opened.
pub const OFFERED_AGAIN: &str =
    "What can't be opened is offered again when BareClip starts and can reach it.";

/// What a closed window or a lost sound or camera means for the recording under way.
pub fn lost_note(lost: &str) -> &'static str {
    match lost {
        WINDOW_CLOSED => {
            "The window being recorded was closed, so its last picture stays for the rest of this recording."
        }
        MICROPHONE_LOST => {
            "The microphone stopped being heard, so the rest of this recording may be without it."
        }
        CAMERA_LOST => {
            "The camera stopped, so its last picture stays for the rest of this recording. It may have been unplugged."
        }
        PC_SOUND_LOST => {
            "The PC's sound output was changed or unplugged, so the rest of this recording may be without the PC's sound."
        }
        _ => {
            "The microphone and the PC's sound stopped being heard, so the rest of this recording may be silent."
        }
    }
}

/// Under the size in Settings, which can't make anything larger.
pub const SCREEN_SIZE_NOTE: &str = "Only used when what you record is larger.";
/// Under the recording keys in Settings.
pub const KEYBINDS_NOTE: &str = "These work from any program while a screen is being recorded. Press a button, then the new keys. Escape keeps the old ones.";
/// Said while waiting for keys to be pressed in Settings.
pub const PRESS_KEYS: &str = "Press the keys…";

/// A size a screen recording can have, with the size it gives something of `source`'s size
/// when that's known, such as `720p (1280 x 720)`.
pub fn recording_size_name(
    size: crate::storage::RecordingSize,
    source: Option<(u32, u32)>,
) -> String {
    use crate::storage::RecordingSize;
    let name = match size {
        RecordingSize::Full => "Full size",
        RecordingSize::P1080 => "1080p",
        RecordingSize::P720 => "720p",
        RecordingSize::P480 => "480p",
    };
    match source {
        Some(source) => {
            let (width, height) = size.video_size(source).unwrap_or(source);
            format!("{name} ({width} x {height})")
        }
        None => name.to_owned(),
    }
}

/// What hovering Start recording says: which keys stop, pause and turn the microphone on or off.
pub fn recording_keys_line(
    stop: crate::hotkeys::Shortcut,
    pause: crate::hotkeys::Shortcut,
    microphone: crate::hotkeys::Shortcut,
) -> String {
    format!(
        "From any program, {} stops, {} pauses and {} turns the microphone on or off.",
        stop.name(),
        pause.name(),
        microphone.name()
    )
}

/// The warning under a recording key that games and typing use.
pub fn plain_key_warning(key: crate::hotkeys::Shortcut) -> String {
    format!(
        "While recording, {} won't work in other programs, including games and typing.",
        key.name()
    )
}

/// Why the keys for Cut, Copy and Paste can't be a recording key, which would take them from every
/// program while recording.
pub const CLIPBOARD_KEYS_REFUSED: &str =
    "Cut, Copy and Paste use those keys in every program, so pick another.";

/// The line under the default microphone, if the one picked isn't plugged in.
pub const DEFAULT_MICROPHONE_GONE: &str =
    "It isn't plugged in now, so recordings start on Windows' default until it is.";

/// The line under the graphics chip choice. `pending` names a choice not yet in use, and `gone`
/// says the picked chip isn't in this PC any more.
pub fn gpu_note(running: &str, pending: Option<&str>, gone: bool) -> String {
    if gone {
        return format!("The chip you picked isn't in this PC now, so this is using {running}.");
    }
    match pending {
        Some(chip) => format!("Restart BareClip to switch to {chip}. It's using {running} now."),
        None => format!("Using {running}. A change here needs a restart."),
    }
}

pub fn encoder_name(encoder: &str) -> &str {
    match encoder {
        name if name.ends_with("_nvenc") => "your NVIDIA GPU",
        name if name.ends_with("_amf") => "your AMD GPU",
        name if name.ends_with("_qsv") => "your Intel GPU",
        name if name.ends_with("_mf") => "Windows",
        _ => "the processor",
    }
}

/// What a full export is going to write.
pub fn full_export_plan(plan: &FullPlan) -> String {
    let settings = &plan.settings;
    let (width, height, rate) = (
        settings.width,
        settings.height,
        frame_rate(plan.frame_rate()),
    );
    match settings.format {
        VideoFormat::H264 => format!(
            "Every frame is redrawn and saved as an H.264 MP4 at {width} x {height} and {rate} fps. This takes longer than copying. {}",
            quality_note(settings.quality),
        ),
        VideoFormat::Av1 => format!(
            "Every frame is redrawn and saved as an AV1 MP4 at {width} x {height} and {rate} fps. This takes much longer: without a graphics chip that makes AV1, about as long as the video itself, or longer. {}",
            quality_note(settings.quality),
        ),
        VideoFormat::Gif => format!(
            "Every frame is redrawn and saved as a GIF at {width} x {height} and {rate} fps. It has no sound, and loops forever."
        ),
    }
}

/// What a format is called in the export window. A copied video stays as it was, so the choice
/// that doesn't re-encode unless it has to is named like the others that start the same way.
pub fn format_name(format: VideoFormat) -> &'static str {
    match format {
        VideoFormat::H264 => "Match source",
        VideoFormat::Av1 => "AV1",
        VideoFormat::Gif => "GIF",
    }
}

/// The warning for a long GIF, because they grow so quickly.
pub fn gif_length_warning(seconds: f64) -> String {
    format!(
        "This GIF will run for {}. GIFs get very large quickly, so expect a big file, or trim the project first.",
        elapsed(seconds)
    )
}

/// A speed as people say it, such as `2x` or `0.25x`.
pub fn speed_name(factor: f64) -> String {
    let two_places = format!("{factor:.2}");
    let trimmed = two_places.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}x")
}

/// What a quality is called in the export window.
pub fn quality_name(quality: Quality) -> &'static str {
    match quality {
        Quality::MatchSource => "Match source",
        Quality::Balanced => "Balanced",
        Quality::Smaller => "Smaller file",
    }
}

/// What a quality will do, in a sentence.
pub fn quality_note(quality: Quality) -> &'static str {
    match quality {
        Quality::MatchSource => {
            "Looks the same as the source. The file can come out larger than it."
        }
        Quality::Balanced => "Hard to tell from the source, at about its size or smaller.",
        Quality::Smaller => "About half the size of Balanced. The loss can show on some footage.",
    }
}

/// A frame rate with no needless decimals, such as `60` or `59.94`.
fn frame_rate(rate: f64) -> String {
    if (rate - rate.round()).abs() < 0.001 {
        format!("{rate:.0}")
    } else {
        format!("{rate:.2}")
    }
}

/// What happened in a finished export that redrew every frame.
fn full_export_summary(report: &FullReport) -> Vec<String> {
    if report.encoder == "gif" {
        let mut lines = vec![
            format!("Finished in {}.", elapsed(report.elapsed.as_secs_f64())),
            format!(
                "{} frames at {} x {} and {} fps, looping forever.",
                report.frames,
                report.width,
                report.height,
                frame_rate(report.frame_rate)
            ),
        ];
        if let Some(bytes) = report.file_bytes {
            lines.push(format!("The GIF is {}.", file_size(bytes)));
        }
        return lines;
    }
    let mut lines = vec![
        format!("Finished in {}.", elapsed(report.elapsed.as_secs_f64())),
        format!(
            "{} frames written at {} x {} and {} fps, encoded using {}.",
            report.frames,
            report.width,
            report.height,
            frame_rate(report.frame_rate),
            encoder_name(&report.encoder)
        ),
    ];
    if report.composited_frames > 0 {
        lines.push(format!(
            "{} frames were fitted to that size on your graphics chip.",
            report.composited_frames
        ));
    }
    if report.black_frames > 0 {
        lines.push(if report.background == BLACK {
            format!("Gaps written as {} black frames.", report.black_frames)
        } else {
            format!(
                "Gaps written as {} frames of the background colour.",
                report.black_frames
            )
        });
    }
    lines
}

/// What happened in a finished export, whichever route it took.
pub fn export_summary(report: &ProjectReport) -> Vec<String> {
    match report {
        ProjectReport::Fast(report) => fast_export_summary(report),
        ProjectReport::Full(report) => full_export_summary(report),
        ProjectReport::Sound(report) => vec![
            format!("Finished in {}.", elapsed(report.elapsed.as_secs_f64())),
            format!(
                "{} of sound saved, with no picture.",
                elapsed(report.length.as_seconds())
            ),
        ],
    }
}

/// What happened in a finished export that copied the video.
fn fast_export_summary(report: &ExportReport) -> Vec<String> {
    let mut lines = vec![format!(
        "Finished in {}.",
        elapsed(report.elapsed.as_secs_f64())
    )];
    lines.push(match (&report.encoder, report.encoded_frames) {
        (Some(encoder), encoded) if encoded > 0 => format!(
            "{} frames copied untouched, {encoded} re-encoded using {}.",
            report.copied_frames,
            encoder_name(encoder)
        ),
        _ => format!("All {} frames copied untouched.", report.copied_frames),
    });
    if report.black_frames > 0 {
        // Gaps in another colour are never copied in, so these are always black.
        lines.push(format!(
            "Gaps written as {} black frames.",
            report.black_frames
        ));
    }
    if report.mode_requested == CutMode::FrameExact && report.mode_used == CutMode::Keyframe {
        lines.push(
            "Frame-exact cuts are not available for this video, so the cuts moved outward to \
             the nearest keyframes."
                .to_owned(),
        );
    }
    lines
}

/// A project's name as the top strip shows it, marked if it has unsaved changes.
pub fn project_title(name: &str, unsaved: bool) -> String {
    if unsaved {
        format!("{name} *")
    } else {
        name.to_owned()
    }
}

/// Orders names the way File Explorer does: ignoring case, with runs of digits compared
/// as numbers, so "clip 2" comes before "clip 10".
pub fn natural_order(a: &str, b: &str) -> Ordering {
    let mut left = a.chars().peekable();
    let mut right = b.chars().peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) if l.is_ascii_digit() && r.is_ascii_digit() => {
                let order = compare_digit_runs(&digit_run(&mut left), &digit_run(&mut right));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(l), Some(r)) => {
                let order = l.to_lowercase().cmp(r.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                left.next();
                right.next();
            }
        }
    }
}

fn digit_run(chars: &mut std::iter::Peekable<std::str::Chars>) -> String {
    let mut run = String::new();
    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
        run.push(digit);
    }
    run
}

/// Compares digits by value without parsing them, so any length of number works.
fn compare_digit_runs(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// The kind of file captions are imported from.
pub const CAPTIONS_EXTENSION: &str = "srt";

/// A clip's length the way the Edit duration window starts it off, such as 5 or 1:30.5.
pub fn duration_to_type(duration: Ticks) -> String {
    let hundredths = (duration.as_seconds() * 100.0).round() as i64;
    let (whole, part) = (hundredths / 100, hundredths % 100);
    let fraction = match part {
        0 => String::new(),
        part if part % 10 == 0 => format!(".{}", part / 10),
        part => format!(".{part:02}"),
    };
    if whole >= 60 {
        format!("{}:{:02}{fraction}", whole / 60, whole % 60)
    } else {
        format!("{whole}{fraction}")
    }
}

/// A length someone typed, in seconds: 5, 5.5, 5s, 1:30 or 1:02:03.5. `None` for anything else.
pub fn typed_duration(typed: &str) -> Option<f64> {
    let typed = typed.trim().trim_end_matches(['s', 'S']).trim();
    if typed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = typed.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut seconds = 0.0;
    for part in parts {
        let value: f64 = part.trim().parse().ok()?;
        if !value.is_finite() || value < 0.0 {
            return None;
        }
        seconds = seconds * 60.0 + value;
    }
    (seconds > 0.0).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `scripts/build-msi.ps1` gives the installer the first version number in this file.
    #[test]
    fn the_version_shown_is_the_one_the_installer_gets() {
        let manifest = include_str!("../../../Cargo.toml");
        let installer_gets = manifest
            .lines()
            .find_map(|line| line.strip_prefix("version = \""))
            .and_then(|rest| rest.strip_suffix('"'))
            .expect("the workspace has a version");

        assert_eq!(version_line(), format!("Version {installer_gets}"));
    }

    /// The LGPL needs the notices to say which FFmpeg the installers really hold.
    #[test]
    fn the_notices_credit_the_ffmpeg_that_is_downloaded() {
        let setup = include_str!("../../../scripts/setup-ffmpeg.ps1");
        let notices = include_str!("../../../assets/licenses/THIRD-PARTY-NOTICES.txt");
        let libraries = include_str!("../../../assets/licenses/FFMPEG-LIBRARIES.txt");
        let values = |start: &str| -> Vec<&str> {
            setup
                .lines()
                .filter_map(|line| line.trim().strip_prefix(start)?.strip_suffix('\''))
                .collect()
        };

        let tags = values("$Tag = '");
        assert_eq!(tags.len(), 1);
        assert!(notices.contains(tags[0]) && libraries.contains(tags[0]));
        let names = values("$Name = 'ffmpeg-");
        assert_eq!(names.len(), 2, "one for x64 and one for ARM64");
        for name in names {
            let (version, _) = name.split_once("-win").expect("a build for Windows");
            assert!(notices.contains(version), "{version}");
        }
    }

    #[test]
    fn the_export_window_says_what_each_format_will_write() {
        let plan = |format| FullPlan::on_canvas(&[], (1920, 1080)).with_format(format);

        assert!(full_export_plan(&plan(VideoFormat::H264)).contains("H.264 MP4"));
        let av1 = full_export_plan(&plan(VideoFormat::Av1));
        assert!(av1.contains("AV1 MP4"));
        assert!(av1.contains("much longer"), "{av1}");
        let gif = full_export_plan(&plan(VideoFormat::Gif));
        assert!(gif.contains("GIF"));
        assert!(gif.contains("no sound"), "{gif}");
    }

    #[test]
    fn a_finished_gif_reports_its_size() {
        let report = FullReport {
            width: 854,
            height: 480,
            frame_rate: 15.0,
            frames: 150,
            composited_frames: 150,
            direct_frames: 0,
            repeated_frames: 0,
            black_frames: 0,
            background: BLACK,
            encoder: "gif".to_owned(),
            gpu: None,
            audio_tracks: 0,
            elapsed: Duration::from_millis(2500),
            file_bytes: Some(12_400_000),
        };

        let summary = export_summary(&ProjectReport::Full(report));

        assert!(
            summary.contains(&"The GIF is 11.8 MB.".to_owned()),
            "{summary:?}"
        );
    }

    #[test]
    fn a_long_gif_is_warned_about() {
        assert_eq!(
            gif_length_warning(65.0),
            "This GIF will run for 1 min 5 s. GIFs get very large quickly, so expect a big file, or trim the project first."
        );
    }

    #[test]
    fn the_chip_note_says_what_is_running_and_when_a_restart_is_owed() {
        assert_eq!(
            gpu_note("the NVIDIA chip", None, false),
            "Using the NVIDIA chip. A change here needs a restart."
        );
        assert_eq!(
            gpu_note("the NVIDIA chip", Some("the AMD chip"), false),
            "Restart BareClip to switch to the AMD chip. It's using the NVIDIA chip now."
        );
        assert_eq!(
            gpu_note("the NVIDIA chip", None, true),
            "The chip you picked isn't in this PC now, so this is using the NVIDIA chip."
        );
    }

    #[test]
    fn the_installer_offers_to_launch_the_app_after_a_fresh_install_only() {
        let installer = include_str!("../../../installer/bareclip.wxs");

        assert!(
            installer
                .contains(r#"Id="WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT" Value="Launch BareClip""#)
        );
        assert!(installer.contains(r#"Id="WIXUI_EXITDIALOGOPTIONALCHECKBOX" Value="1""#));
        assert!(
            installer
                .contains(r#"Property="WixShellExecTarget" Value="[INSTALLFOLDER]bareclip.exe""#)
        );
        assert!(installer.contains("WIXUI_EXITDIALOGOPTIONALCHECKBOX = 1 AND NOT Installed"));
    }

    #[test]
    fn the_player_opens_21_kinds_of_file_and_never_ts_or_images() {
        let all: Vec<&str> = PLAYER_VIDEO_EXTENSIONS
            .iter()
            .chain(&AUDIO_EXTENSIONS)
            .copied()
            .collect();
        assert_eq!(all.len(), 21);
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 21, "no type is listed twice");
        for extension in VIDEO_EXTENSIONS.iter().chain(&AUDIO_EXTENSIONS) {
            assert_eq!(
                all.contains(extension),
                *extension != "ts",
                "the player takes what Edit with BareClip takes: .{extension}"
            );
        }
        assert!(is_playable(Path::new(r"C:\clips\Match 2.MP4")));
        assert!(is_playable(Path::new("song.aiff")));
        for name in [
            "code.ts",
            "photo.png",
            "project.bareclip",
            "notes",
            "clip.mp4.txt",
        ] {
            assert!(!is_playable(Path::new(name)), "{name}");
        }
    }

    /// The text of one component of the installer, so a test checks what is inside it.
    fn installer_component(id: &str) -> &'static str {
        let installer = include_str!("../../../installer/bareclip.wxs");
        let start = installer
            .find(&format!(r#"<Component Id="{id}""#))
            .unwrap_or_else(|| panic!("the installer has {id}"));
        let end = start + installer[start..].find("</Component>").unwrap();
        &installer[start..end]
    }

    #[test]
    fn the_installer_test_checks_every_licence_installed() {
        let test = include_str!("../../../scripts/test-msi.ps1");
        let licences: Vec<&str> = installer_component("Licenses")
            .split("<File ")
            .skip(1)
            .filter_map(|file| file.split("Name=\"").nth(1)?.split('"').next())
            .collect();
        assert!(licences.len() >= 9, "{licences:?}");
        for licence in licences {
            assert!(test.contains(&format!("'{licence}'")), "{licence}");
        }
    }

    #[test]
    fn every_edit_with_bareclip_entry_is_inside_its_component() {
        let edit_with = installer_component("EditWith");
        for extension in VIDEO_EXTENSIONS.iter().chain(&AUDIO_EXTENSIONS) {
            assert_eq!(
                edit_with.contains(&format!(r"\.{extension}\shell\BareClip.Edit")),
                *extension != "ts",
                ".{extension}"
            );
        }
        let installer = include_str!("../../../installer/bareclip.wxs");
        let product = &installer[..installer.find("<Package").unwrap()];
        assert!(
            !product.contains("RegistryKey"),
            "nothing sits inside the Product's own tag"
        );
    }

    #[test]
    fn the_installer_registers_the_player_for_all_21_kinds_without_taking_any_over() {
        let player = installer_component("PlayerTypes");
        let command = format!(
            "&quot;[INSTALLFOLDER]bareclip.exe&quot; {} &quot;%1&quot;",
            crate::handoff::PLAY_FLAG
        );
        assert_eq!(
            player.matches(&command).count(),
            2,
            "video and audio open with --play"
        );
        for (kinds, type_name) in [
            (&PLAYER_VIDEO_EXTENSIONS[..], "BareClip.Video"),
            (&AUDIO_EXTENSIONS[..], "BareClip.Audio"),
        ] {
            for extension in kinds {
                assert!(
                    player.contains(&format!(
                        r#"Key="FileAssociations" Name=".{extension}" Type="string" Value="{type_name}""#
                    )),
                    "Default apps lists .{extension}"
                );
                assert!(
                    player.contains(&format!(
                        r#"Key="Software\Classes\.{extension}\OpenWithProgids" Name="{type_name}""#
                    )),
                    ".{extension} has BareClip in Open with"
                );
            }
        }
        assert_eq!(player.matches("FileAssociations").count(), 21);
        assert!(player.contains(r#"Key="Software\RegisteredApplications" Name="BareClip""#));
        assert!(!player.contains(r"Software\Classes\.ts"), "never .ts");
        // Taking a type over would set the default value of its own key, which isn't done.
        assert!(!player.contains(r#"Key="Software\Classes\.mp4" "#));
        let installer = include_str!("../../../installer/bareclip.wxs");
        assert!(installer.contains(r#"<ComponentRef Id="PlayerTypes" />"#));
    }

    #[test]
    fn the_last_page_offers_the_default_player_on_a_first_install_and_explorer_is_told() {
        let installer = include_str!("../../../installer/bareclip.wxs");
        assert!(installer.contains(r#"Property="MAKE_DEFAULT_PLAYER" CheckBoxValue="1" Text="Make BareClip your default player""#));
        assert!(
            installer.contains(r#"<Property Id="MAKE_DEFAULT_PLAYER" Value="1" />"#),
            "ticked"
        );
        assert!(installer.contains("NOT Installed AND NOT WIX_UPGRADE_DETECTED</Condition>"));
        assert!(installer.contains("ms-settings:defaultapps?registeredAppUser=BareClip"));
        assert!(installer.contains("ms-settings:defaultapps?registeredAppMachine=BareClip"));
        assert!(installer.contains(&format!(r#"ExeCommand="{}""#, crate::handoff::REFRESH_FLAG)));
        assert!(installer.contains(r#"After="WriteRegistryValues">NOT REMOVE~="ALL""#));
        assert!(installer.contains(r#"After="RemoveRegistryValues">REMOVE~="ALL""#));
    }
    /// The installer's "Edit with BareClip" goes on every video and sound type the app takes,
    /// apart from .ts, which TypeScript uses too, and never on images or projects.
    #[test]
    fn the_right_click_menu_covers_what_the_app_takes_except_ts() {
        let installer = include_str!("../../../installer/bareclip.wxs");
        let has_menu = |extension: &str| {
            installer.contains(&format!(
                r"SystemFileAssociations\.{extension}\shell\BareClip.Edit"
            ))
        };
        for extension in VIDEO_EXTENSIONS.iter().chain(&AUDIO_EXTENSIONS) {
            assert_eq!(has_menu(extension), *extension != "ts", ".{extension}");
        }
        for extension in MEDIA_EXTENSIONS
            .iter()
            .filter(|extension| !VIDEO_EXTENSIONS.contains(extension))
            .filter(|extension| !AUDIO_EXTENSIONS.contains(extension))
            .chain(&[project::EXTENSION])
        {
            assert!(!has_menu(extension), ".{extension} has no menu entry");
        }
        let entries = installer.matches(r"\shell\BareClip.Edit").count();
        assert_eq!(entries, VIDEO_EXTENSIONS.len() + AUDIO_EXTENSIONS.len() - 1);
        assert!(installer.contains(&format!(r"Software\Classes\.{}", project::EXTENSION)));
        assert!(installer.contains(&format!(
            "&quot;[INSTALLFOLDER]bareclip.exe&quot; {} &quot;%1&quot;",
            crate::handoff::EDIT_FLAG
        )));
    }

    #[test]
    fn a_typed_length_can_be_seconds_or_minutes_and_seconds() {
        assert_eq!(typed_duration("5"), Some(5.0));
        assert_eq!(typed_duration(" 5.5s "), Some(5.5));
        assert_eq!(typed_duration("1:30"), Some(90.0));
        assert_eq!(typed_duration("1:02:03.5"), Some(3723.5));
    }

    #[test]
    fn anything_that_isnt_a_length_is_refused() {
        for typed in ["", "s", "abc", "-5", "0", "1:2:3:4", "1:x", "inf", "NaN"] {
            assert_eq!(typed_duration(typed), None, "{typed}");
        }
    }

    #[test]
    fn a_length_is_offered_the_way_it_is_typed() {
        for (seconds, shown) in [
            (5.0, "5"),
            (5.5, "5.5"),
            (5.25, "5.25"),
            (90.0, "1:30"),
            (90.5, "1:30.5"),
        ] {
            assert_eq!(duration_to_type(Ticks::from_seconds(seconds)), shown);
            assert_eq!(typed_duration(shown), Some(seconds));
        }
    }

    #[test]
    fn a_speed_is_named_with_no_needless_decimals() {
        assert_eq!(speed_name(2.0), "2x");
        assert_eq!(speed_name(0.25), "0.25x");
        assert_eq!(speed_name(1.5), "1.5x");
        assert_eq!(speed_name(16.0), "16x");
        assert_eq!(speed_name(0.1), "0.1x");
    }

    #[test]
    fn names_sort_the_way_file_explorer_sorts_them() {
        let mut names = [
            "clip 10.mp4",
            "Clip 2.mp4",
            "clip 1.mp4",
            "another.mp4",
            "clip.mp4",
        ];

        names.sort_by(|a, b| natural_order(a, b));

        assert_eq!(
            names,
            [
                "another.mp4",
                "clip 1.mp4",
                "Clip 2.mp4",
                "clip 10.mp4",
                "clip.mp4"
            ]
        );
    }

    #[test]
    fn numbers_compare_by_value_at_any_length() {
        assert_eq!(natural_order("a007", "a7b"), Ordering::Less);
        assert_eq!(
            natural_order("a99999999999999999999999", "a100000000000000000000000"),
            Ordering::Less
        );
        assert_eq!(natural_order("same", "same"), Ordering::Equal);
    }
    use std::time::Duration;

    #[test]
    fn the_warning_for_several_videos_counts_their_clips() {
        assert_eq!(
            remove_many_warning(2, 1),
            "These 2 videos have 1 clip on the timeline, which will be removed too."
        );
        assert_eq!(
            remove_many_warning(3, 5),
            "These 3 videos have 5 clips on the timeline, which will be removed too."
        );
    }

    #[test]
    fn the_gap_warning_says_how_much_dead_space_there_is() {
        assert_eq!(
            gap_warning(1, Ticks::from_seconds(2.5), BLACK),
            "1 gap of 2.5s will export as black picture and silence."
        );
        assert_eq!(
            gap_warning(3, Ticks::from_seconds(10.0), BLACK),
            "3 gaps, 10s in total, will export as black picture and silence."
        );
        assert_eq!(
            gap_warning(1, Ticks::from_seconds(2.5), [200, 30, 30]),
            "1 gap of 2.5s will export as your background colour and silence."
        );
    }

    fn full_report() -> FullReport {
        FullReport {
            width: 1920,
            height: 1080,
            frame_rate: 60000.0 / 1001.0,
            frames: 600,
            composited_frames: 240,
            direct_frames: 300,
            repeated_frames: 0,
            black_frames: 60,
            background: BLACK,
            encoder: "h264_nvenc".to_owned(),
            gpu: Some("NVIDIA GeForce RTX 3060".to_owned()),
            audio_tracks: 2,
            elapsed: Duration::from_millis(4000),
            file_bytes: None,
        }
    }

    #[test]
    fn a_full_export_reports_what_it_wrote() {
        let lines = export_summary(&ProjectReport::Full(full_report()));

        assert!(lines[1].contains("600 frames"), "{lines:?}");
        assert!(lines[1].contains("1920 x 1080"), "{lines:?}");
        assert!(lines[1].contains("59.94 fps"), "{lines:?}");
        assert!(lines[1].contains("your NVIDIA GPU"), "{lines:?}");
        assert!(lines[2].contains("240 frames"), "{lines:?}");
        assert!(lines[3].contains("60 black frames"), "{lines:?}");
    }

    #[test]
    fn gaps_drawn_in_another_colour_arent_called_black() {
        let mut report = full_report();
        report.background = [200, 30, 30];

        let lines = export_summary(&ProjectReport::Full(report));

        assert_eq!(
            lines[3],
            "Gaps written as 60 frames of the background colour."
        );
    }

    #[test]
    fn a_full_export_that_needed_no_fitting_doesnt_mention_it() {
        let mut report = full_report();
        report.composited_frames = 0;
        report.black_frames = 0;

        let lines = export_summary(&ProjectReport::Full(report));

        assert_eq!(lines.len(), 2, "{lines:?}");
    }

    #[test]
    fn whole_frame_rates_have_no_decimals() {
        assert_eq!(frame_rate(60.0), "60");
        assert_eq!(frame_rate(30000.0 / 1001.0), "29.97");
    }

    fn report() -> ExportReport {
        ExportReport {
            mode_requested: CutMode::FrameExact,
            mode_used: CutMode::FrameExact,
            sections: 1,
            copied_frames: 100,
            black_frames: 0,
            encoded_frames: 20,
            encoder: Some("h264_nvenc".to_owned()),
            audio_tracks: 1,
            elapsed: Duration::from_millis(2500),
        }
    }

    #[test]
    fn clip_lengths_stay_precise_until_they_get_long() {
        assert_eq!(clip_length(Ticks::from_seconds(3.38)), "3.4s");
        assert_eq!(clip_length(Ticks::from_seconds(46.0)), "46s");
        assert_eq!(clip_length(Ticks::from_seconds(90.0)), "1m 30s");
        assert_eq!(clip_length(Ticks::from_seconds(3723.0)), "1h 2m 3s");
    }

    #[test]
    fn a_cards_length_has_no_hours_until_it_reaches_one() {
        assert_eq!(nearest_second(Ticks::from_seconds(0.97)), "0:01");
        assert_eq!(nearest_second(Ticks::from_seconds(2.99)), "0:03");
        assert_eq!(nearest_second(Ticks::from_seconds(8.4)), "0:08");
        assert_eq!(nearest_second(Ticks::from_seconds(89.6)), "1:30");
        assert_eq!(whole_time(Ticks::from_seconds(8.4)), "0:08");
        assert_eq!(whole_time(Ticks::from_seconds(84.0)), "1:24");
        assert_eq!(whole_time(Ticks::from_seconds(3723.0)), "1:02:03");
    }

    #[test]
    fn dead_space_is_mentioned_after_an_export_that_had_some() {
        let mut with_gap = report();
        with_gap.black_frames = 30;

        assert!(
            fast_export_summary(&with_gap)
                .iter()
                .any(|line| line.contains("30 black frames"))
        );
        assert!(
            !fast_export_summary(&report())
                .iter()
                .any(|line| line.contains("black"))
        );
    }

    #[test]
    fn the_export_takes_the_project_name_beside_the_first_video_with_its_type() {
        assert_eq!(
            default_output_path("untitled", Path::new("C:/videos/match.mkv")),
            Path::new("C:/videos/untitled.mkv")
        );
        assert_eq!(
            default_output_path("Final round", Path::new("C:/videos/match.mp4")),
            Path::new("C:/videos/Final round.mp4")
        );
    }

    #[test]
    fn a_first_video_without_a_type_exports_as_mp4() {
        assert_eq!(
            default_output_path("untitled", Path::new("C:/videos/match")),
            Path::new("C:/videos/untitled.mp4")
        );
    }

    #[test]
    fn a_video_type_typed_into_the_name_is_not_doubled() {
        let first = Path::new("C:/videos/match.mkv");
        assert_eq!(
            default_output_path("clip.mkv", first),
            Path::new("C:/videos/clip.mkv")
        );
        assert_eq!(
            default_output_path("clip.MP4", first),
            Path::new("C:/videos/clip.mkv")
        );
        assert_eq!(
            default_output_path(".mp4", first),
            Path::new("C:/videos/untitled.mkv")
        );
    }

    #[test]
    fn dots_that_are_part_of_the_name_stay() {
        assert_eq!(
            default_output_path("v1.2 final", Path::new("C:/videos/match.mp4")),
            Path::new("C:/videos/v1.2 final.mp4")
        );
    }

    #[test]
    fn characters_windows_refuses_are_replaced() {
        assert_eq!(safe_file_name("a/b:c*d?"), "a-b-c-d-");
        assert_eq!(safe_file_name("line\nbreak"), "line-break");
        assert_eq!(safe_file_name("  spaced  "), "spaced");
        assert_eq!(safe_file_name("ends with dots..."), "ends with dots");
    }

    #[test]
    fn a_name_with_nothing_usable_falls_back_to_the_default() {
        assert_eq!(safe_file_name("..."), project::DEFAULT_NAME);
        assert_eq!(safe_file_name("   "), project::DEFAULT_NAME);
    }

    #[test]
    fn names_of_windows_devices_are_kept_from_being_devices() {
        for device in ["CON", "nul", "Com1", "LPT9", "aux.final"] {
            assert_eq!(safe_file_name(device), format!("{device} video"));
        }
        for fine in ["console", "com0", "com10", "lpt", "nullable", "c\u{f6}n1"] {
            assert_eq!(safe_file_name(fine), fine);
        }
    }

    #[test]
    fn non_english_names_are_kept() {
        assert_eq!(
            safe_file_name("\u{c95}\u{ca8}\u{ccd}\u{ca8}\u{ca1} \u{52d5}\u{753b}"),
            "\u{c95}\u{ca8}\u{ccd}\u{ca8}\u{ca1} \u{52d5}\u{753b}"
        );
    }

    #[test]
    fn sizes_use_a_readable_unit() {
        assert_eq!(file_size(512), "512 bytes");
        assert_eq!(file_size(2048), "2.0 KB");
        assert_eq!(file_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(file_size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn durations_use_a_readable_form() {
        assert_eq!(short_duration(Ticks::from_seconds(12.34)), "12.3 s");
        assert_eq!(short_duration(Ticks::from_seconds(84.0)), "1 min 24 s");
        assert_eq!(short_duration(Ticks::from_seconds(7500.0)), "2 h 5 min");
    }

    #[test]
    fn elapsed_time_is_written_out() {
        assert_eq!(elapsed(2.5), "2.5 seconds");
        assert_eq!(elapsed(90.0), "1 min 30 s");
    }

    #[test]
    fn known_codecs_get_their_usual_names() {
        assert_eq!(codec_name("h264"), "H.264");
        assert_eq!(codec_name("vp9"), "VP9");
    }

    #[test]
    fn audio_tracks_use_their_title_or_position() {
        let mut track = AudioInfo {
            codec: "aac".to_owned(),
            channels: 2,
            sample_rate: 48_000,
            title: Some("Microphone".to_owned()),
            language: None,
        };
        assert_eq!(audio_track_summary(0, &track), "Microphone: AAC, stereo");

        track.title = None;
        track.channels = 6;
        assert_eq!(audio_track_summary(1, &track), "Track 2: AAC, 6 channels");
    }

    #[test]
    fn the_plan_describes_copying_and_encoding() {
        assert!(plan_summary(100, 0).contains("All 100 frames are copied"));
        assert!(plan_summary(0, 12).contains("All 12 frames are re-encoded"));
        assert!(plan_summary(100, 12).contains("100 frames are copied"));
    }

    #[test]
    fn the_remove_warning_counts_the_clips() {
        assert!(remove_warning("a.mp4", 1).contains("1 clip on"));
        assert!(remove_warning("a.mp4", 3).contains("3 clips on"));
    }

    #[test]
    fn the_report_says_what_did_the_work() {
        let lines = fast_export_summary(&report());

        assert_eq!(lines[0], "Finished in 2.5 seconds.");
        assert!(lines[1].contains("20 re-encoded using your NVIDIA GPU"));
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn a_clean_copy_does_not_mention_encoding() {
        let mut clean = report();
        clean.encoded_frames = 0;
        clean.encoder = None;

        assert_eq!(
            fast_export_summary(&clean)[1],
            "All 100 frames copied untouched."
        );
    }

    #[test]
    fn falling_back_to_keyframe_cuts_is_never_silent() {
        let mut fallback = report();
        fallback.mode_used = CutMode::Keyframe;
        fallback.encoded_frames = 0;
        fallback.encoder = None;

        let lines = fast_export_summary(&fallback);

        assert!(lines[2].contains("moved outward"));
    }

    #[test]
    fn software_encoding_is_named_plainly() {
        assert_eq!(encoder_name("libopenh264"), "the processor");
        assert_eq!(encoder_name("hevc_amf"), "your AMD GPU");
    }
}
