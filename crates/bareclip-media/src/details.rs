//! Everything a file says about itself, for the player's info panel, and writing a copy of a
//! file with new tags. This is apart from `probe`, which reads only what playing needs and has
//! to stay fast.

use std::{
    ffi::CStr,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use bareclip_core::time::Ticks;
use ffmpeg_next::{
    self as ffmpeg, Packet, codec, codec::packet::side_data::Type as SideData, encoder, ffi,
    format, format::stream::Disposition, media::Type,
};

use crate::{error::MediaError, probe::length_of, tags};

mod boxes;

/// One stream of a file, described.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamDetails {
    Picture {
        codec: String,
        profile: Option<String>,
        width: u32,
        height: u32,
        /// Frames a second on average.
        frame_rate: f64,
        /// Whether frames come at uneven times, as they do in many screen recordings.
        variable_rate: bool,
        /// Bits per colour value, such as 8 or 10.
        bit_depth: Option<u32>,
        /// The colour standard, such as BT.709.
        colours: Option<String>,
        hdr: Option<&'static str>,
        bit_rate: Option<u64>,
    },
    Sound {
        codec: String,
        profile: Option<String>,
        channels: u16,
        /// How the channels are laid out, such as stereo or 5.1.
        layout: Option<String>,
        sample_rate: u32,
        bit_rate: Option<u64>,
        name: Option<String>,
        language: Option<String>,
    },
}

/// Everything shown about a file.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaDetails {
    /// The container's long name, such as "QuickTime / MOV".
    pub container: String,
    pub duration: Ticks,
    pub size_bytes: u64,
    /// The whole file's bits a second.
    pub bit_rate: Option<u64>,
    /// Picture and sound streams, in the file's order, leaving out a song's cover.
    pub streams: Vec<StreamDetails>,
    pub subtitles: usize,
    pub chapters: usize,
    /// Every tag on the file itself, such as title, artist, encoder and creation time.
    pub tags: Vec<(String, String)>,
}

impl MediaDetails {
    /// A tag's value, ignoring case in its name.
    pub fn tag(&self, name: &str) -> Option<&str> {
        self.tags
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn text_of(pointer: *const std::os::raw::c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    // SAFETY: FFmpeg's name functions give static, nul-terminated strings or null.
    Some(
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned(),
    )
}

fn rate_of(rational: ffmpeg::Rational) -> f64 {
    if rational.denominator() == 0 {
        0.0
    } else {
        f64::from(rational.numerator()) / f64::from(rational.denominator())
    }
}

/// The name of a sound track in an M4A, whose only place for it is the name of what handles the
/// track. Most programs put their own there, such as "SoundHandler" or "Core Media Audio".
fn name_in_m4a(metadata: &ffmpeg::DictionaryRef) -> Option<String> {
    tags::tag(metadata, "handler_name").filter(|name| {
        let name = name.to_lowercase();
        !name.trim().is_empty() && !name.contains("handle") && !name.contains("media")
    })
}

/// Where an Ogg or Opus file keeps the tags other kinds keep on the file itself: on its sound.
fn tagged_stream(input: &format::context::Input) -> Option<usize> {
    let is_sound = |stream: &format::stream::Stream| stream.parameters().medium() == Type::Audio;
    (input.format().name() == "ogg")
        .then(|| input.streams().find(is_sound))
        .flatten()
        .map(|stream| stream.index())
}

/// Reads everything the info panel shows. It reads only the file's header, so it is quick, but
/// it runs off the interface's thread anyway.
pub fn read_details(path: &Path) -> Result<MediaDetails, MediaError> {
    crate::init()?;
    let size_bytes = std::fs::metadata(path)?.len();
    let mut input = crate::open::input(path)?;
    let container = input.format().description().to_owned();
    let duration = length_of(&mut input);
    let song = tagged_stream(&input);
    let is_m4a =
        tags::tag(&input.metadata(), "major_brand").is_some_and(|brand| brand.trim_end() == "M4A");
    // SAFETY: the context is live for this whole function.
    let bit_rate = unsafe { (*input.as_ptr()).bit_rate };
    let mut streams = Vec::new();
    let mut subtitles = 0;
    for stream in input.streams() {
        let parameters = stream.parameters();
        // SAFETY: the parameters belong to a live stream, and only plain fields are read.
        let raw = unsafe { &*parameters.as_ptr() };
        let codec = parameters.id().name().to_owned();
        let profile = text_of(unsafe { ffi::avcodec_profile_name(raw.codec_id, raw.profile) });
        let stream_bit_rate = u64::try_from(raw.bit_rate).ok().filter(|rate| *rate > 0);
        let metadata = stream.metadata();
        match parameters.medium() {
            Type::Video if !stream.disposition().contains(Disposition::ATTACHED_PIC) => {
                let average = rate_of(stream.avg_frame_rate());
                let base = rate_of(stream.rate());
                // SAFETY: the format is one of FFmpeg's own, or none, which gives null.
                let description = unsafe {
                    ffi::av_pix_fmt_desc_get(std::mem::transmute::<i32, ffi::AVPixelFormat>(
                        raw.format,
                    ))
                };
                let bit_depth = if raw.bits_per_raw_sample > 0 {
                    Some(raw.bits_per_raw_sample as u32)
                } else if description.is_null() {
                    None
                } else {
                    // SAFETY: a non-null description is a static table entry.
                    Some(unsafe { (*description).comp[0].depth } as u32)
                };
                let transfer = raw.color_trc;
                let hdr = match transfer {
                    ffi::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084 => Some("HDR10 (PQ)"),
                    ffi::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67 => Some("HLG"),
                    _ => None,
                };
                let colours = (raw.color_space != ffi::AVColorSpace::AVCOL_SPC_UNSPECIFIED)
                    .then(|| text_of(unsafe { ffi::av_color_space_name(raw.color_space) }))
                    .flatten()
                    .map(|name| name.to_uppercase().replace("BT", "BT."));
                streams.push(StreamDetails::Picture {
                    codec,
                    profile,
                    width: raw.width.max(0) as u32,
                    height: raw.height.max(0) as u32,
                    frame_rate: average,
                    variable_rate: average > 0.0 && base > 0.0 && (average - base).abs() > 0.01,
                    bit_depth,
                    colours,
                    hdr,
                    bit_rate: stream_bit_rate,
                });
            }
            Type::Audio => {
                let mut described = [0_u8; 64];
                // SAFETY: the buffer's size is passed, and FFmpeg ends what it writes with a nul.
                let written = unsafe {
                    ffi::av_channel_layout_describe(
                        &raw.ch_layout,
                        described.as_mut_ptr().cast(),
                        described.len(),
                    )
                };
                let layout = (written > 0)
                    .then(|| text_of(described.as_ptr().cast()))
                    .flatten();
                streams.push(StreamDetails::Sound {
                    codec,
                    profile,
                    channels: raw.ch_layout.nb_channels.max(0) as u16,
                    layout,
                    sample_rate: raw.sample_rate.max(0) as u32,
                    bit_rate: stream_bit_rate,
                    name: if song == Some(stream.index()) {
                        // Its title is the song's.
                        None
                    } else {
                        tags::tag(&metadata, "title")
                            .or_else(|| tags::tag(&metadata, "name"))
                            .or_else(|| is_m4a.then(|| name_in_m4a(&metadata)).flatten())
                    },
                    language: tags::tag(&metadata, "language").filter(|language| language != "und"),
                });
            }
            Type::Subtitle => subtitles += 1,
            _ => {}
        }
    }
    let song = song.and_then(|index| input.stream(index));
    let on_sound = song.as_ref().map(|stream| stream.metadata());
    let on_file = input.metadata();
    let mut tags: Vec<(String, String)> = tags::entries(&on_file)
        .chain(on_sound.iter().flat_map(tags::entries))
        .map(|(key, value)| {
            let shown = |text: &CStr| text.to_string_lossy().into_owned();
            (shown(key), shown(value))
        })
        .collect();
    if input.format().name().contains("mp4")
        && let Some(made) = boxes::creation_time(path)
        && let Some((_, value)) = tags.iter_mut().find(|(key, _)| key == "creation_time")
    {
        // A file that keeps the time twice gives both, its header's first.
        let others = value.find(';').map_or("", |end| &value[end..]);
        *value = format!("{made}{others}");
    }
    Ok(MediaDetails {
        container,
        duration,
        size_bytes,
        bit_rate: u64::try_from(bit_rate).ok().filter(|rate| *rate > 0),
        streams,
        subtitles,
        chapters: input.chapters().count(),
        tags,
    })
}

/// Which tags BareClip can write into a kind of file, by its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TagSupport {
    pub artist: bool,
    /// The moment the file says it was made, `creation_time`. Only MP4, MOV and Matroska have a
    /// place for it that players read.
    pub creation_time: bool,
}

pub fn tag_support(path: &Path) -> TagSupport {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match extension.as_str() {
        "mp4" | "m4v" | "mov" | "m4a" | "mkv" | "mka" | "webm" => TagSupport {
            artist: true,
            creation_time: true,
        },
        "mp3" | "flac" | "ogg" | "opus" => TagSupport {
            artist: true,
            creation_time: false,
        },
        _ => TagSupport {
            artist: false,
            creation_time: false,
        },
    }
}

/// New values for tags. `None` leaves a tag as it is, and an empty value takes it away.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagChanges {
    pub artist: Option<String>,
    /// As FFmpeg writes it, such as `2025-09-14T01:35:00.000000Z`.
    pub creation_time: Option<String>,
}

/// Writes a copy of a file with changed tags, copying every stream, the chapters and the
/// other tags exactly, with nothing re-encoded. `progress` gets the share of the file copied.
/// A copy that would lose another tag fails, naming it. A cancelled or failed copy leaves no
/// file behind.
pub fn write_with_tags(
    source: &Path,
    copy: &Path,
    changes: &TagChanges,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<(), MediaError> {
    crate::init()?;
    let muxer = guess_muxer(source)?;
    let in_boxes = matches!(muxer.as_str(), "mp4" | "mov" | "ipod");
    let result = if in_boxes {
        let quicktime = muxer == "mov";
        boxes::copy_with_tags(source, copy, changes, quicktime, cancel, &mut progress)
    } else {
        copy_with_tags(source, copy, changes, cancel, &mut progress)
    }
    .and_then(|()| {
        let lost = lost_tags(source, copy, changes)?;
        if lost.is_empty() {
            Ok(())
        } else {
            Err(MediaError::TagsLost(lost))
        }
    });
    if result.is_err() {
        let _ = std::fs::remove_file(copy);
    }
    result
}

fn copy_with_tags(
    source: &Path,
    copy: &Path,
    changes: &TagChanges,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<(), MediaError> {
    let size = std::fs::metadata(source)?.len().max(1);
    let mut input = crate::open::input(source)?;
    let muxer = guess_muxer(source)?;
    let mut output = crate::open::output_as(copy, &muxer)?;

    let song = tagged_stream(&input);
    let mut places = Vec::new();
    for stream in input.streams() {
        if song.is_some() && stream.disposition().contains(Disposition::ATTACHED_PIC) {
            // FFmpeg reads a song's cover from Ogg and can't write it back.
            return Err(MediaError::TagsLost(vec!["cover picture".to_owned()]));
        }
        // SAFETY: the stream is live, and `discard` is a plain field.
        let hidden = unsafe { (*stream.as_ptr()).discard } == ffi::AVDiscard::AVDISCARD_ALL;
        if hidden {
            // A track FFmpeg keeps to itself, such as an MP4's chapter text, which the muxer
            // writes again from the chapters.
            places.push(None);
            continue;
        }
        let medium = stream.parameters().medium();
        let mut added = output.add_stream(encoder::find(codec::Id::None))?;
        added.set_parameters(stream.parameters());
        added.set_time_base(stream.time_base());
        added.set_avg_frame_rate(stream.avg_frame_rate());
        added.set_rate(stream.rate());
        let mut metadata = tags::copy_of(&stream.metadata(), |_| true);
        if song == Some(stream.index()) {
            apply_changes(&mut metadata, changes);
        }
        added.set_metadata(metadata);
        // SAFETY: both streams are live, and these are plain fields the muxer reads.
        unsafe {
            (*added.as_mut_ptr()).disposition = (*stream.as_ptr()).disposition;
            if !matches!(medium, Type::Video | Type::Audio) {
                // Data and subtitles take whatever tag the muxer gives them.
                (*added.parameters().as_mut_ptr()).codec_tag = 0;
            }
        }
        places.push(Some((added.index(), stream.time_base())));
    }
    for chapter in input.chapters() {
        let metadata = chapter.metadata();
        let title = tags::raw_tag(&metadata, "title").unwrap_or_default();
        let mut added = output.add_chapter(
            chapter.id(),
            chapter.time_base(),
            chapter.start(),
            chapter.end(),
            "",
        )?;
        tags::set_title(&mut added, title);
    }
    let mut metadata = tags::copy_of(&input.metadata(), |_| true);
    if song.is_none() {
        apply_changes(&mut metadata, changes);
    }
    output.set_metadata(metadata);
    output.write_header()?;
    let output_bases: Vec<ffmpeg::Rational> =
        output.streams().map(|stream| stream.time_base()).collect();

    let is_vorbis = song
        .and_then(|index| input.stream(index))
        .is_some_and(|stream| stream.parameters().id() == codec::Id::VORBIS);
    let mut first_time = None;
    let mut packet = Packet::empty();
    let mut last_report = 0.0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Cancelled);
        }
        match packet.read(&mut input) {
            Ok(()) => {}
            Err(ffmpeg::Error::Eof) => break,
            Err(error) => return Err(error.into()),
        }
        let index = packet.stream();
        let Some(&Some((place, from))) = places.get(index) else {
            continue;
        };
        let read_to = packet.position();
        packet.set_stream(place);
        if is_vorbis && song == Some(index) {
            // FFmpeg counts the first packet, which only readies the decoder, as before zero and
            // gives the last its whole length. Ogg's own times do neither, and a copy without
            // them would play on past the end.
            let first = *first_time.get_or_insert(packet.pts().unwrap_or(0).min(0));
            packet.set_pts(packet.pts().map(|time| time - first));
            packet.set_dts(packet.dts().map(|time| time - first));
            packet.set_duration(packet.duration() - left_off_the_end(&packet));
        }
        packet.rescale_ts(from, output_bases[place]);
        packet.set_position(-1);
        packet.write_interleaved(&mut output)?;
        if read_to > 0 {
            let share = (read_to as f64 / size as f64).min(1.0) as f32;
            if share - last_report >= 0.01 {
                last_report = share;
                progress(share);
            }
        }
    }
    output.write_trailer()?;
    progress(1.0);
    Ok(())
}

/// How many of a packet's last samples aren't to be heard, as when a song ends partway through it.
fn left_off_the_end(packet: &Packet) -> i64 {
    packet
        .side_data()
        .filter(|side| side.kind() == SideData::SkipSamples)
        .find_map(|side| side.data().get(4..8)?.try_into().ok())
        .map_or(0, |samples| i64::from(u32::from_le_bytes(samples)))
}

/// Every tag of a file, each with the stream it is on, or none for the file's own, and what else
/// each stream says about its picture or sound. Streams FFmpeg hides are left out and not
/// counted, as they are in a copy.
fn all_tags(path: &Path) -> Result<Vec<(Option<usize>, String, String)>, MediaError> {
    let input = crate::open::input(path)?;
    let mut tags = Vec::new();
    let mut add = |stream, metadata: ffmpeg::DictionaryRef| {
        for (key, value) in tags::entries(&metadata) {
            // Spelled out where it isn't plain letters, so two different values that aren't
            // UTF-8 never look the same.
            let value = value.to_bytes().escape_ascii().to_string();
            tags.push((stream, key.to_string_lossy().to_ascii_lowercase(), value));
        }
    };
    add(None, input.metadata());
    let shown = input.streams().filter(|stream| {
        // SAFETY: the stream is live, and `discard` is a plain field.
        unsafe { (*stream.as_ptr()).discard != ffi::AVDiscard::AVDISCARD_ALL }
    });
    let mut details = Vec::new();
    for (place, stream) in shown.enumerate() {
        add(Some(place), stream.metadata());
        for (name, value) in stream_details(&stream) {
            details.push((Some(place), name, value));
        }
    }
    tags.append(&mut details);
    Ok(tags)
}

/// What a stream holds apart from its packets and tags: its cover, if it is one, and side data
/// such as which way up a picture goes or how a 360-degree one is laid out.
fn stream_details(stream: &format::stream::Stream) -> Vec<(String, String)> {
    let mut details = Vec::new();
    // SAFETY: the stream is live, its cover and side data belong to it, and each comes with its
    // own length, checked to be there before it is read.
    unsafe {
        let raw = &*stream.as_ptr();
        let read = |data: *const u8, length: usize| {
            if data.is_null() {
                String::new()
            } else {
                format!("{:?}", std::slice::from_raw_parts(data, length))
            }
        };
        if raw.disposition & ffi::AV_DISPOSITION_ATTACHED_PIC != 0 {
            let cover = &raw.attached_pic;
            let value = read(cover.data, cover.size.max(0) as usize);
            details.push(("cover picture".to_owned(), value));
        }
        let parameters = &*raw.codecpar;
        for place in 0..parameters.nb_coded_side_data.max(0) as usize {
            let side = &*parameters.coded_side_data.add(place);
            let name = text_of(ffi::av_packet_side_data_name(side.type_)).unwrap_or_default();
            details.push((name.to_lowercase(), read(side.data, side.size)));
        }
    }
    details
}

/// The names of the source's tags that the copy doesn't have, or has with another value, apart
/// from those being changed and those the muxer always writes itself.
fn lost_tags(source: &Path, copy: &Path, changes: &TagChanges) -> Result<Vec<String>, MediaError> {
    let kept = all_tags(copy)?;
    let mut lost: Vec<String> = all_tags(source)?
        .into_iter()
        .filter(|tag| {
            let (stream, key, _) = tag;
            let expected = match key.as_str() {
                "encoder" | "major_brand" | "minor_version" | "compatible_brands" => true,
                // Matroska's muxer measures each stream.
                "duration" => stream.is_some(),
                "creation_time" => changes.creation_time.is_some(),
                // MP4 gives a tag that names its language a second time, such as `artist-eng`.
                key => {
                    changes.artist.is_some()
                        && (key == "artist" || (key.starts_with("artist-") && key.len() == 10))
                }
            };
            !expected && !kept.contains(tag)
        })
        .map(|(_, key, _)| key)
        .collect();
    lost.sort();
    lost.dedup();
    Ok(lost)
}

fn apply_changes(metadata: &mut ffmpeg::Dictionary, changes: &TagChanges) {
    if let Some(artist) = &changes.artist {
        set_or_remove(metadata, "artist", artist);
    }
    if let Some(time) = &changes.creation_time {
        set_or_remove(metadata, "creation_time", time);
    }
}

fn set_or_remove(metadata: &mut ffmpeg::Dictionary, key: &str, value: &str) {
    let mut kept = tags::copy_of(metadata, |name| !tags::is_named(name, key));
    if !value.trim().is_empty() {
        kept.set(key, value.trim());
    }
    *metadata = kept;
}

/// The muxer for a file's own kind, going by its extension, so a copy is written the same way
/// whatever it is named.
fn guess_muxer(path: &Path) -> Result<String, MediaError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let name = match extension.as_str() {
        "mp4" | "m4v" => "mp4",
        "mov" => "mov",
        "m4a" => "ipod",
        "mkv" | "mka" => "matroska",
        "webm" => "webm",
        "mp3" => "mp3",
        "flac" => "flac",
        "ogg" => "ogg",
        "opus" => "opus",
        _ => return Err(ffmpeg::Error::MuxerNotFound.into()),
    };
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests;
