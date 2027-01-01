//! Cuts a stretch out of a sound-only file into a file of the same kind, or an MKA for the few
//! kinds that can't be written.
//!
//! Compressed sound such as MP3, AAC, Ogg, Opus and WMA is cut by copying whole packets, so
//! nothing is re-encoded. A packet is 20 to 26 milliseconds, and the kept part covers both
//! ends, so it starts at most one packet before the start and ends at most one after the end.
//! Uncompressed WAV, AIFF, MP4 and MOV are cut to the exact sample by slicing their packets, and
//! FLAC is decoded and written again, which loses nothing. A file with several sound tracks keeps
//! them all, copied in whole packets so they stay in time with each other.

use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use bareclip_core::{
    time::{TICKS_PER_SECOND, Ticks, TimeBase},
    timeline::TimeRange,
};
use ffmpeg_next::{
    self as ffmpeg, Packet, Rational, codec, encoder, format, format::Sample, frame, media::Type,
};

use crate::{error::MediaError, export::claim_temporary, probe::to_time_base};

/// How a sound file was cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundCut {
    /// Whole packets copied, landing within one packet of each end.
    Packets,
    /// Cut to the exact sample, losing nothing.
    Exact,
}

/// Kinds whose uncompressed sound is copied in whole packets, keeping each packet's own time.
/// All but the transport streams count in whole milliseconds, too coarse to time sliced packets
/// by, and a transport stream packs its sound in blocks that can't be sliced.
const WHOLE_PACKETS_ONLY: [&str; 7] = ["mkv", "mka", "flv", "wmv", "ts", "mts", "m2ts"];

fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
}

/// The muxer that writes this kind of file with only sound in it, by its extension. AVI is left
/// out, because copied AAC, AC-3 and MP3 come out of its muxer with the wrong times.
fn muxer_for(path: &Path) -> Option<&'static str> {
    Some(match extension_of(path)?.as_str() {
        "mp3" => "mp3",
        "aac" => "adts",
        "m4a" => "ipod",
        "ogg" => "ogg",
        "opus" => "opus",
        "wma" => "asf",
        "mka" => "matroska",
        "wav" => "wav",
        "aiff" => "aiff",
        "flac" => "flac",
        "mp4" | "m4v" => "mp4",
        "mov" => "mov",
        "mkv" => "matroska",
        "webm" => "webm",
        "ts" | "mts" | "m2ts" => "mpegts",
        "wmv" => "asf",
        "flv" => "flv",
        "3gp" => "3gp",
        _ => return None,
    })
}

/// Whether `cut_sound` can write the kind of file this name says. MKA holds the sound of any
/// kind it can't.
pub fn can_cut_sound_into(path: &Path) -> bool {
    muxer_for(path).is_some()
}

/// Cuts `range` of a sound file into `output`, whose name says the kind of file. A failed or
/// cancelled cut leaves nothing behind, and a file already called `output` as it was.
pub fn cut_sound(
    input: &Path,
    output: &Path,
    range: TimeRange,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<SoundCut, MediaError> {
    crate::init()?;
    if crate::same_file(input, output) {
        return Err(MediaError::SameInputAndOutput);
    }
    let temporary = claim_temporary(output)?;
    let result = cut(input, &temporary, range, cancel, progress).and_then(|how| {
        fs::rename(&temporary, output)?;
        Ok(how)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// What a cut that found nothing to write says, rather than saving an empty file.
fn no_sound_there() -> MediaError {
    MediaError::Render("There is no sound in that part.".to_owned())
}

fn cut(
    input_path: &Path,
    output_path: &Path,
    range: TimeRange,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<SoundCut, MediaError> {
    let mut input = crate::open::input(input_path)?;
    let sounds: Vec<(usize, codec::Id)> = input
        .streams()
        .filter(|stream| stream.parameters().medium() == Type::Audio)
        .map(|stream| (stream.index(), stream.parameters().id()))
        .collect();
    let &(index, codec_id) = sounds.first().ok_or(MediaError::NoVideoStream)?;
    let one_track = sounds.len() == 1;
    let muxer = muxer_for(output_path).ok_or(ffmpeg::Error::MuxerNotFound)?;
    let mut output = crate::open::output_as(output_path, muxer)?;
    if one_track && codec_id == codec::Id::FLAC {
        decode_and_write_flac(&mut input, index, &mut output, range, cancel, progress)?;
        return Ok(SoundCut::Exact);
    }
    let whole_packets = extension_of(input_path)
        .is_some_and(|extension| WHOLE_PACKETS_ONLY.contains(&extension.as_str()));
    let exact = one_track && is_pcm(codec_id) && !whole_packets;
    let indexes: Vec<usize> = sounds.iter().map(|(index, _)| *index).collect();
    copy_packets(
        &mut input,
        &indexes,
        &mut output,
        range,
        cancel,
        progress,
        exact,
    )?;
    Ok(if exact {
        SoundCut::Exact
    } else {
        SoundCut::Packets
    })
}

fn is_pcm(id: codec::Id) -> bool {
    id.name().starts_with("pcm_")
}

/// A sound track being copied.
struct CopiedTrack {
    /// Its place in the file it comes from.
    index: usize,
    time_base: Rational,
    sample_rate: i32,
    /// How many bytes one sample of every channel takes, or zero if packets can't be sliced.
    block: usize,
    start_pts: i64,
    end_pts: i64,
    /// The copy has reached the end of the range.
    ended: bool,
}

/// Adds a track to the copy, like the one it comes from.
fn add_track(
    input: &format::context::Input,
    index: usize,
    output: &mut format::context::Output,
    range: TimeRange,
) -> Result<CopiedTrack, MediaError> {
    let stream = input.stream(index).ok_or(MediaError::NoVideoStream)?;
    let parameters = stream.parameters();
    let time_base = stream.time_base();
    // SAFETY: the parameters belong to a live stream, and only plain fields are read.
    let raw = unsafe { &*parameters.as_ptr() };
    let bits = unsafe { ffmpeg::ffi::av_get_bits_per_sample(raw.codec_id) };
    let block = (bits.max(0) as usize / 8) * raw.ch_layout.nb_channels.max(0) as usize;
    let sample_rate = raw.sample_rate.max(1);
    let mut added = output.add_stream(encoder::find(codec::Id::None))?;
    added.set_parameters(parameters);
    added.set_time_base(time_base);
    added.set_metadata(stream.metadata().to_owned());
    // SAFETY: both streams are live, and these are plain fields the muxer reads: which track
    // plays by default, and a tag it picks itself when it is zero.
    unsafe {
        (*added.as_mut_ptr()).disposition = (*stream.as_ptr()).disposition;
        (*added.parameters().as_mut_ptr()).codec_tag = 0;
    }
    let base = to_time_base(time_base);
    Ok(CopiedTrack {
        index,
        time_base,
        sample_rate,
        block,
        start_pts: range.start.to_pts(base),
        end_pts: range.end.to_pts(base),
        ended: false,
    })
}

/// Copies the packets of each track that overlap the range, starting the copy at zero.
/// `exact`, for a single uncompressed track, slices its packets to the exact sample.
fn copy_packets(
    input: &mut format::context::Input,
    indexes: &[usize],
    output: &mut format::context::Output,
    range: TimeRange,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
    exact: bool,
) -> Result<(), MediaError> {
    let mut tracks = indexes
        .iter()
        .map(|index| add_track(input, *index, output, range))
        .collect::<Result<Vec<CopiedTrack>, MediaError>>()?;
    output.set_metadata(input.metadata().to_owned());
    output.write_header()?;
    crate::preview::seek_to_seconds(input, range.start.as_seconds())?;

    let mut packet = Packet::empty();
    // When the first packet copied begins. Every track counts from it, to stay in time. Whole
    // packets are timed in ticks, because a track can count in steps as long as a packet.
    let mut zero: Option<i64> = None;
    let ticks_base = Rational(1, TICKS_PER_SECOND as i32);
    let mut next_pts = 0_i64;
    let mut wrote = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Cancelled);
        }
        match packet.read(input) {
            Ok(()) => {}
            Err(ffmpeg::Error::Eof) => break,
            Err(error) => return Err(error.into()),
        }
        let Some(place) = tracks
            .iter()
            .position(|track| track.index == packet.stream())
        else {
            continue;
        };
        let Some(pts) = packet.pts().or(packet.dts()) else {
            continue;
        };
        let CopiedTrack {
            time_base,
            sample_rate,
            block,
            start_pts,
            end_pts,
            ..
        } = tracks[place];
        let length = packet.duration().max(0);
        if pts + length.max(1) <= start_pts {
            continue;
        }
        if pts >= end_pts {
            tracks[place].ended = true;
            if tracks.iter().all(|track| track.ended) {
                break;
            }
            continue;
        }
        let mut written = packet.clone();
        let mut written_base = time_base;
        if exact && block > 0 {
            // Slice the samples to the range, which loses nothing in uncompressed sound.
            let data = packet.data().unwrap_or_default();
            let samples = data.len() / block;
            let samples_per_pts = f64::from(sample_rate) * f64::from(time_base.numerator())
                / f64::from(time_base.denominator());
            let skip = (((start_pts - pts).max(0) as f64) * samples_per_pts).round() as usize;
            let until = (((end_pts - pts) as f64) * samples_per_pts).round() as usize;
            let (skip, until) = (skip.min(samples), until.min(samples));
            if until <= skip {
                continue;
            }
            written = Packet::copy(&data[skip * block..until * block]);
            let kept = (until - skip) as f64 / samples_per_pts;
            written.set_pts(Some(next_pts));
            written.set_dts(Some(next_pts));
            written.set_duration(kept.round() as i64);
            next_pts += kept.round() as i64;
        } else {
            let ticks = |pts: i64| Ticks::from_pts(pts, to_time_base(time_base)).0;
            let from = *zero.get_or_insert(ticks(pts));
            written.set_pts(Some(ticks(pts) - from));
            written.set_dts(packet.dts().map(|dts| ticks(dts) - from));
            written.set_duration(ticks(packet.duration()));
            written_base = ticks_base;
        }
        let out_base = output
            .stream(place)
            .map_or(Rational(1, sample_rate), |stream| stream.time_base());
        written.set_stream(place);
        written.rescale_ts(written_base, out_base);
        written.set_position(-1);
        written.write_interleaved(output)?;
        wrote = true;
        let share = ((pts - start_pts) as f64 / (end_pts - start_pts).max(1) as f64) as f32;
        progress(share.clamp(0.0, 1.0));
    }
    if !wrote {
        return Err(no_sound_there());
    }
    output.write_trailer()?;
    progress(1.0);
    Ok(())
}

/// Decodes FLAC and writes the range again as FLAC, to the exact sample. FLAC loses nothing,
/// so the samples come out the same.
fn decode_and_write_flac(
    input: &mut format::context::Input,
    index: usize,
    output: &mut format::context::Output,
    range: TimeRange,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<(), MediaError> {
    let (time_base, parameters) = {
        let stream = input.stream(index).ok_or(MediaError::NoVideoStream)?;
        (stream.time_base(), stream.parameters())
    };
    let mut decoder = codec::context::Context::from_parameters(parameters)?
        .decoder()
        .audio()?;
    decoder.set_packet_time_base(time_base);
    let rate = decoder.rate();
    let channels = usize::from(decoder.channels());
    // Twenty-four bit FLAC decodes into 32-bit values, which FLAC writes back as they were.
    let wide = matches!(
        decoder.format(),
        Sample::I32(_) | Sample::F32(_) | Sample::F64(_)
    );
    let bits = unsafe { (*decoder.as_ptr()).bits_per_raw_sample };
    let codec = encoder::find(codec::Id::FLAC).ok_or(ffmpeg::Error::EncoderNotFound)?;
    let mut context = codec::context::Context::new_with_codec(codec)
        .encoder()
        .audio()?;
    context.set_rate(rate as i32);
    context.set_channel_layout(decoder_layout(channels));
    let format = if wide {
        Sample::I32(format::sample::Type::Packed)
    } else {
        Sample::I16(format::sample::Type::Packed)
    };
    context.set_format(format);
    context.set_time_base(Rational(1, rate as i32));
    // SAFETY: a plain field the encoder reads when it opens.
    unsafe {
        (*context.as_mut_ptr()).bits_per_raw_sample = bits;
    }
    let mut encoder = context.open_as(codec)?;
    let frame_size = (encoder.frame_size() as usize).max(1024);
    {
        let mut added = output.add_stream(codec)?;
        added.set_parameters(&encoder);
        added.set_time_base(Rational(1, rate as i32));
    }
    output.set_metadata(input.metadata().to_owned());
    output.write_header()?;
    let out_base = output
        .stream(0)
        .map_or(Rational(1, rate as i32), |stream| stream.time_base());

    let start_sample = (range.start.as_seconds() * f64::from(rate)).round() as i64;
    let end_sample = (range.end.as_seconds() * f64::from(rate)).round() as i64;
    crate::preview::seek_to_seconds(input, range.start.as_seconds())?;
    let samples_base = TimeBase {
        num: 1,
        den: rate as i32,
    };

    // Interleaved samples waiting to fill a whole frame for the encoder.
    let mut waiting: Vec<i32> = Vec::new();
    let mut written = 0_i64;
    let send = |encoder: &mut encoder::Audio,
                waiting: &mut Vec<i32>,
                written: &mut i64,
                output: &mut format::context::Output,
                all: bool|
     -> Result<(), MediaError> {
        while waiting.len() >= frame_size * channels || (all && !waiting.is_empty()) {
            let count = (waiting.len() / channels).min(frame_size);
            let mut frame = frame::Audio::new(format, count, decoder_layout(channels));
            frame.set_rate(rate);
            let taken: Vec<i32> = waiting.drain(..count * channels).collect();
            let data = frame.data_mut(0);
            if wide {
                for (to, sample) in data.as_chunks_mut::<4>().0.iter_mut().zip(&taken) {
                    *to = sample.to_le_bytes();
                }
            } else {
                for (to, sample) in data.as_chunks_mut::<2>().0.iter_mut().zip(&taken) {
                    *to = (*sample as i16).to_le_bytes();
                }
            }
            frame.set_pts(Some(*written));
            *written += count as i64;
            encoder.send_frame(&frame)?;
            drain(encoder, output, out_base, rate)?;
        }
        Ok(())
    };

    let mut decoded = frame::Audio::empty();
    let mut packet = Packet::empty();
    let mut finished = false;
    while !finished {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Cancelled);
        }
        let ended = match packet.read(input) {
            Ok(()) => false,
            Err(ffmpeg::Error::Eof) => true,
            Err(error) => return Err(error.into()),
        };
        if ended {
            decoder.send_eof()?;
        } else if packet.stream() == index {
            decoder.send_packet(&packet)?;
        } else {
            continue;
        }
        while decoder.receive_frame(&mut decoded).is_ok() {
            let first = Ticks::from_pts(decoded.pts().unwrap_or(0), to_time_base(time_base));
            let first = first.to_pts(samples_base);
            let interleaved = interleave(&decoded, channels);
            for (offset, chunk) in interleaved.chunks(channels).enumerate() {
                let at = first + offset as i64;
                if at >= start_sample && at < end_sample {
                    waiting.extend_from_slice(chunk);
                }
            }
            if first + decoded.samples() as i64 >= end_sample {
                finished = true;
            }
            let share = (first - start_sample) as f64 / (end_sample - start_sample).max(1) as f64;
            progress((share as f32).clamp(0.0, 1.0));
            send(&mut encoder, &mut waiting, &mut written, output, false)?;
        }
        if ended {
            finished = true;
        }
    }
    send(&mut encoder, &mut waiting, &mut written, output, true)?;
    if written == 0 {
        return Err(no_sound_there());
    }
    encoder.send_eof()?;
    drain(&mut encoder, output, out_base, rate)?;
    output.write_trailer()?;
    progress(1.0);
    Ok(())
}

fn decoder_layout(channels: usize) -> ffmpeg::ChannelLayout {
    ffmpeg::ChannelLayout::default(channels as i32)
}

fn drain(
    encoder: &mut encoder::Audio,
    output: &mut format::context::Output,
    out_base: Rational,
    rate: u32,
) -> Result<(), MediaError> {
    let mut packet = Packet::empty();
    while encoder.receive_packet(&mut packet).is_ok() {
        packet.set_stream(0);
        packet.rescale_ts(Rational(1, rate as i32), out_base);
        packet.write_interleaved(output)?;
    }
    Ok(())
}

/// A decoded frame's samples, every channel's in turn, as whole numbers at their own depth.
fn interleave(frame: &frame::Audio, channels: usize) -> Vec<i32> {
    let count = frame.samples();
    let mut samples = Vec::with_capacity(count * channels);
    let read = |plane: usize, at: usize, wide: bool| -> i32 {
        let data = frame.data(plane);
        if wide {
            let start = at * 4;
            i32::from_le_bytes([
                data[start],
                data[start + 1],
                data[start + 2],
                data[start + 3],
            ])
        } else {
            let start = at * 2;
            i32::from(i16::from_le_bytes([data[start], data[start + 1]]))
        }
    };
    let (wide, planar) = match frame.format() {
        Sample::I32(kind) => (true, kind == format::sample::Type::Planar),
        Sample::I16(kind) => (false, kind == format::sample::Type::Planar),
        _ => (true, false),
    };
    for sample in 0..count {
        for channel in 0..channels {
            samples.push(if planar {
                read(channel, sample, wide)
            } else {
                read(0, sample * channels + channel, wide)
            });
        }
    }
    samples
}

#[cfg(test)]
mod tests;
