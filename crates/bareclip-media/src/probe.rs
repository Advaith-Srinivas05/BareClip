//! Reads a media file's details and its table of video frames.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use bareclip_core::{
    splice::{FrameEntry, FrameIndex},
    time::{Ticks, TimeBase},
    timeline::STILL_LENGTH,
};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::{
    Packet,
    color::TransferCharacteristic,
    ffi,
    format::{
        context::Input,
        stream::{Disposition, Stream},
    },
    media::Type,
    util::rational::Rational,
};

use crate::{error::MediaError, preview::seek_to_seconds, tags, turn::Orientation};

#[derive(Clone, Debug, PartialEq)]
pub struct VideoInfo {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub pixel_format: String,
    pub time_base: TimeBase,
    /// Average frames per second.
    pub frame_rate: f64,
    pub is_hdr: bool,
    /// How the stored pictures are turned to show the right way up. `width` and `height` are
    /// already the size the right way up.
    pub orientation: Orientation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioInfo {
    pub codec: String,
    pub channels: u16,
    pub sample_rate: u32,
    pub title: Option<String>,
    pub language: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub container: String,
    pub size_bytes: u64,
    pub duration: Ticks,
    pub video: VideoInfo,
    pub audio: Vec<AudioInfo>,
}

impl VideoInfo {
    /// What stands in for the picture of a file that only has sound.
    fn no_picture() -> Self {
        Self {
            codec: String::new(),
            width: 0,
            height: 0,
            pixel_format: String::new(),
            time_base: TimeBase { num: 1, den: 1000 },
            frame_rate: 0.0,
            is_hdr: false,
            orientation: Orientation::Upright,
        }
    }
}

impl MediaInfo {
    /// Whether this file only has sound, like an MP3.
    pub fn is_sound_only(&self) -> bool {
        self.video.codec.is_empty()
    }

    /// What messages call this file.
    pub fn file_name(&self) -> String {
        self.path.file_name().map_or_else(
            || "A video".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    /// Whether this file is one picture, like a PNG.
    pub fn is_still(&self) -> bool {
        self.duration == STILL_LENGTH
    }
}

/// Whether FFmpeg read a file as an image. A GIF counts, because only its first picture is used.
fn is_image_format(name: &str) -> bool {
    name == "image2" || name == "gif" || name.ends_with("_pipe")
}

/// Why two videos cannot be joined by copying, in words for the user. They must share
/// a picture format and matching audio tracks, or a player could not read the result.
pub fn join_problem(first: &MediaInfo, other: &MediaInfo) -> Option<String> {
    let reason = if first.video.codec != other.video.codec {
        format!(
            "uses {} video instead of {}",
            other.video.codec, first.video.codec
        )
    } else if (first.video.width, first.video.height) != (other.video.width, other.video.height) {
        format!(
            "is {} x {} instead of {} x {}",
            other.video.width, other.video.height, first.video.width, first.video.height
        )
    } else if first.video.orientation != other.video.orientation {
        // A copied file can only say one way up for all of its pictures.
        "is turned a different way".to_owned()
    } else if first.video.pixel_format != other.video.pixel_format {
        "uses a different colour format".to_owned()
    } else if first.audio.len() != other.audio.len() {
        format!(
            "has {} audio tracks instead of {}",
            other.audio.len(),
            first.audio.len()
        )
    } else if first.audio.iter().zip(&other.audio).any(|(a, b)| {
        a.codec != b.codec || a.channels != b.channels || a.sample_rate != b.sample_rate
    }) {
        "has audio in a different format".to_owned()
    } else {
        return None;
    };
    Some(format!(
        "{} {reason}, so it can't be copied together with {}.",
        other.file_name(),
        first.file_name()
    ))
}

pub(crate) fn to_time_base(rational: Rational) -> TimeBase {
    TimeBase {
        num: rational.numerator(),
        den: rational.denominator(),
    }
}

/// The real video in a file. An MP3's cover art is stored as a one-picture video, but it isn't one.
/// Of several, it is the first the file says to show by default, or the first of all. Everything
/// that reads a picture asks here, so one track's details never go with another's frames.
pub(crate) fn video_stream_of(input: &Input) -> Option<Stream<'_>> {
    input
        .streams()
        .filter(|stream| {
            stream.parameters().medium() == Type::Video
                && !stream.disposition().contains(Disposition::ATTACHED_PIC)
        })
        .min_by_key(|stream| !stream.disposition().contains(Disposition::DEFAULT))
}

/// Where a file's own clock is when its sound starts, in seconds. A transport stream's usually
/// starts at 1.4. A file with a picture goes by its own clock throughout, so this is zero for one.
pub(crate) fn sound_clock_start(input: &Input) -> f64 {
    if video_stream_of(input).is_some() {
        return 0.0;
    }
    // SAFETY: the context is live, and this reads one plain field, which is far below zero when
    // the file doesn't say.
    let start = unsafe { (*input.as_ptr()).start_time };
    start.max(0) as f64 / f64::from(ffi::AV_TIME_BASE)
}

/// How long a file is. FFmpeg takes a transport stream to end about where its last packet starts,
/// which can hold a third of a second of sound, so the end of one with only sound is read.
pub(crate) fn length_of(input: &mut Input) -> Ticks {
    let stated = Ticks::from_pts(
        input.duration().max(0),
        TimeBase {
            num: 1,
            den: ffi::AV_TIME_BASE,
        },
    );
    if input.format().name() != "mpegts" || video_stream_of(input).is_some() {
        return stated;
    }
    let start = sound_clock_start(input);
    let stated_end = start + stated.as_seconds();
    if seek_to_seconds(input, stated_end - 1.0).is_err() {
        return stated;
    }
    let bases: Vec<Option<f64>> = input
        .streams()
        .map(|stream| {
            (stream.parameters().medium() == Type::Audio).then(|| f64::from(stream.time_base()))
        })
        .collect();
    let mut end = stated_end;
    let mut packet = Packet::empty();
    while packet.read(input).is_ok() {
        if let Some(Some(base)) = bases.get(packet.stream())
            && let Some(pts) = packet.pts()
        {
            let packet_end = (pts as f64 + packet.duration() as f64) * base;
            // A damaged time can be thousands of years on.
            if packet_end < stated_end + 1.0 {
                end = end.max(packet_end);
            }
        }
    }
    Ticks::from_seconds(end - start)
}

pub fn probe(path: &Path) -> Result<MediaInfo, MediaError> {
    crate::init()?;
    let size_bytes = std::fs::metadata(path)?.len();
    let mut input = crate::open::input(path)?;
    let still = is_image_format(input.format().name());

    let video = match video_stream_of(&input) {
        Some(video_stream) => {
            let context =
                ffmpeg::codec::context::Context::from_parameters(video_stream.parameters())?;
            let codec = context.id();
            let decoder = context.decoder().video()?;
            let rate = video_stream.avg_frame_rate();
            // A photo says which way up it is in its picture, and a video in its stream. A
            // damaged image reports its problem when its picture is read, as it always has.
            let orientation = if still {
                Orientation::Upright
            } else {
                Orientation::of_stream(&video_stream)
            };
            let (width, height) = still
                .then(|| crate::still::upright_size(path).ok())
                .flatten()
                .unwrap_or_else(|| orientation.turned_size(decoder.width(), decoder.height()));
            VideoInfo {
                codec: codec.name().to_owned(),
                width,
                height,
                pixel_format: format!("{:?}", decoder.format()),
                time_base: to_time_base(video_stream.time_base()),
                frame_rate: if still || rate.denominator() == 0 {
                    0.0
                } else {
                    f64::from(rate.numerator()) / f64::from(rate.denominator())
                },
                is_hdr: matches!(
                    decoder.color_transfer_characteristic(),
                    TransferCharacteristic::SMPTE2084 | TransferCharacteristic::ARIB_STD_B67
                ),
                orientation,
            }
        }
        None => VideoInfo::no_picture(),
    };

    if still {
        return Ok(MediaInfo {
            path: path.to_owned(),
            container: input.format().name().to_owned(),
            size_bytes,
            duration: STILL_LENGTH,
            video,
            audio: Vec::new(),
        });
    }

    let mut audio = Vec::new();
    for stream in input.streams() {
        if stream.parameters().medium() != Type::Audio {
            continue;
        }
        let context = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        let codec = context.id();
        let decoder = context.decoder().audio()?;
        let metadata = stream.metadata();
        audio.push(AudioInfo {
            codec: codec.name().to_owned(),
            channels: decoder.channels(),
            sample_rate: decoder.rate(),
            // An MP4 written in pieces, as recordings are, keeps the name as "name".
            title: tags::tag(&metadata, "title").or_else(|| tags::tag(&metadata, "name")),
            language: tags::tag(&metadata, "language"),
        });
    }

    if video.codec.is_empty() && audio.is_empty() {
        return Err(MediaError::NoVideoStream);
    }

    Ok(MediaInfo {
        path: path.to_owned(),
        container: input.format().name().to_owned(),
        size_bytes,
        duration: length_of(&mut input),
        video,
        audio,
    })
}

/// Tells the demuxer to skip every stream except the ones to keep.
pub(crate) fn discard_other_streams(input: &mut Input, keep: &[usize]) {
    // SAFETY: the pointers come from a live input context, and the loop stays
    // within its stream count. `discard` is a plain field read by the demuxer.
    unsafe {
        let context = input.as_mut_ptr();
        for index in 0..(*context).nb_streams as usize {
            let stream = *(*context).streams.add(index);
            (*stream).discard = if keep.contains(&index) {
                ffi::AVDiscard::AVDISCARD_DEFAULT
            } else {
                ffi::AVDiscard::AVDISCARD_ALL
            };
        }
    }
}

/// Lists every frame in the video stream without decoding any of them.
/// `progress` receives the fraction of the file read, from 0 to 1.
pub fn scan_frames(
    path: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<FrameIndex, MediaError> {
    crate::init()?;
    let mut input = crate::open::input(path)?;
    let video_index = video_stream_of(&input)
        .ok_or(MediaError::NoVideoStream)?
        .index();
    let duration = input.duration().max(1);
    let time_base = input
        .stream(video_index)
        .ok_or(MediaError::NoVideoStream)?
        .time_base();
    discard_other_streams(&mut input, &[video_index]);

    let mut frames: Vec<FrameEntry> = Vec::new();
    let mut stated_dts = Vec::new();
    for (stream, packet) in input.packets() {
        if stream.index() != video_index {
            continue;
        }
        let Some(pts) = packet.pts() else {
            continue;
        };
        frames.push(FrameEntry {
            pts,
            dts: pts,
            duration: packet.duration(),
            keyframe: packet.is_key(),
        });
        stated_dts.push(packet.dts());
        if frames.len().is_multiple_of(256) {
            if cancel.load(Ordering::Relaxed) {
                return Err(MediaError::Cancelled);
            }
            let seconds = f64::from(time_base) * pts as f64;
            progress(
                (seconds * f64::from(ffi::AV_TIME_BASE) / duration as f64).clamp(0.0, 1.0) as f32,
            );
        }
    }
    if frames.is_empty() {
        return Err(MediaError::NoFrames);
    }

    fill_missing_durations(&mut frames);
    set_decode_times(&mut frames, &stated_dts);
    Ok(FrameIndex::new(frames))
}

/// Gives frames, in the order they are stored, the decode times the file states. Matroska states
/// none for the first few when some are stored out of order. Those have to come before the frame
/// stored next, and never after the frame is shown, so they count back from the first one stated.
fn set_decode_times(frames: &mut [FrameEntry], stated: &[Option<i64>]) {
    let mut shown: Vec<i64> = frames.iter().map(|frame| frame.pts).collect();
    shown.sort_unstable();
    for position in (0..frames.len()).rev() {
        let pts = frames[position].pts;
        frames[position].dts = stated[position].unwrap_or_else(|| {
            frames.get(position + 1).map_or(pts, |next| {
                let gap = (shown[position + 1] - shown[position]).max(1);
                (next.dts - gap).min(pts)
            })
        });
    }
}

/// Some containers leave frame durations out. The gap to the next shown frame is
/// what actually matters, so it replaces any missing value.
fn fill_missing_durations(frames: &mut [FrameEntry]) {
    let mut order: Vec<usize> = (0..frames.len()).collect();
    order.sort_by_key(|&index| frames[index].pts);

    let mut previous_gap = 1;
    for position in 0..order.len() {
        let current = order[position];
        let gap = order
            .get(position + 1)
            .map(|&next| frames[next].pts - frames[current].pts);
        if frames[current].duration <= 0 {
            frames[current].duration = gap.filter(|gap| *gap > 0).unwrap_or(previous_gap);
        }
        previous_gap = gap.filter(|gap| *gap > 0).unwrap_or(previous_gap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pts: i64, duration: i64) -> FrameEntry {
        FrameEntry {
            pts,
            dts: pts,
            duration,
            keyframe: false,
        }
    }

    fn info(name: &str) -> MediaInfo {
        MediaInfo {
            path: PathBuf::from(name),
            container: "matroska,webm".to_owned(),
            size_bytes: 1,
            duration: Ticks(1),
            video: VideoInfo {
                codec: "h264".to_owned(),
                width: 2560,
                height: 1440,
                pixel_format: "YUV420P".to_owned(),
                time_base: TimeBase { num: 1, den: 1000 },
                frame_rate: 60.0,
                is_hdr: false,
                orientation: Orientation::Upright,
            },
            audio: vec![AudioInfo {
                codec: "aac".to_owned(),
                channels: 2,
                sample_rate: 48_000,
                title: None,
                language: None,
            }],
        }
    }

    #[test]
    fn videos_in_the_same_format_can_join() {
        let mut other = info("b.mkv");
        other.video.frame_rate = 30.0;
        other.video.time_base = TimeBase {
            num: 1,
            den: 90_000,
        };

        assert_eq!(join_problem(&info("a.mkv"), &other), None);
    }

    #[test]
    fn differences_that_break_a_join_are_explained() {
        let first = info("a.mkv");
        let check = |change: fn(&mut MediaInfo), wanted: &str| {
            let mut other = info("b.mkv");
            change(&mut other);
            let problem = join_problem(&first, &other).expect("these cannot join");
            assert!(problem.starts_with("b.mkv"), "{problem}");
            assert!(problem.contains(wanted), "{problem}");
        };

        check(|o| o.video.codec = "hevc".to_owned(), "hevc");
        check(|o| o.video.width = 1920, "1920 x 1440");
        check(
            |o| o.video.pixel_format = "YUV420P10LE".to_owned(),
            "colour format",
        );
        check(|o| o.audio.clear(), "0 audio tracks");
        check(
            |o| o.audio[0].sample_rate = 44_100,
            "audio in a different format",
        );
        check(
            |o| o.audio[0].codec = "opus".to_owned(),
            "audio in a different format",
        );
        check(|o| o.audio[0].channels = 1, "audio in a different format");
    }

    #[test]
    fn missing_durations_come_from_the_next_shown_frame() {
        let mut frames = [entry(0, 0), entry(40, 0), entry(10, 0), entry(90, 0)];

        fill_missing_durations(&mut frames);

        assert_eq!(frames[0].duration, 10);
        assert_eq!(frames[2].duration, 30);
        assert_eq!(frames[1].duration, 50);
        assert_eq!(frames[3].duration, 50);
    }

    #[test]
    fn missing_decode_times_count_back_from_the_first_one_stated() {
        let mut frames = [0, 100, 33, 67, 200, 133].map(|pts| entry(pts, 33));

        set_decode_times(
            &mut frames,
            &[None, None, None, Some(0), Some(33), Some(67)],
        );

        assert_eq!(frames.map(|frame| frame.dts), [-100, -67, -33, 0, 33, 67]);
    }

    #[test]
    fn frames_stored_in_order_with_no_decode_times_are_decoded_as_they_are_shown() {
        let mut frames = [0, 33, 67, 100].map(|pts| entry(pts, 40));

        set_decode_times(&mut frames, &[None; 4]);

        assert_eq!(frames.map(|frame| frame.dts), [0, 33, 67, 100]);
    }

    #[test]
    fn durations_already_present_are_kept() {
        let mut frames = [entry(0, 7), entry(10, 3)];

        fill_missing_durations(&mut frames);

        assert_eq!(frames[0].duration, 7);
        assert_eq!(frames[1].duration, 3);
    }
}
