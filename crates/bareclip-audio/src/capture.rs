//! Listens to a microphone. What it hears goes into a queue as stereo, at the microphone's own
//! rate, for a recording to take from, and how loud it is goes to a meter.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Instant,
};

use cpal::{
    FromSample, Sample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};

/// How much sound the queue holds before the oldest is lost, in seconds. Far more than the
/// recording ever lets wait.
const QUEUE_SECONDS: usize = 4;
const CHANNELS: usize = 2;
/// How long a microphone may send nothing before its sound counts as missing, in milliseconds.
const MISSING_AFTER: u64 = 500;
/// How long a device's sound has to go on missing before it counts as lost, in milliseconds.
const LOST_AFTER: u64 = 2_000;
/// Looks further apart than this, in milliseconds, had the PC asleep between them. Its clock goes
/// on, but nothing could be heard.
const SLEPT_AFTER: u64 = 1_000;
/// How long sound already on its way may still arrive after a device drops out, in milliseconds.
const LAST_SOUND: u64 = 1_000;

/// A microphone Windows offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Microphone {
    pub name: String,
    pub is_default: bool,
}

/// Every microphone, with Windows' default first.
pub fn microphones() -> Vec<Microphone> {
    let host = cpal::default_host();
    let default = host.default_input_device().map(|device| device.to_string());
    let mut found: Vec<Microphone> = host
        .input_devices()
        .map(|devices| {
            devices
                .map(|device| {
                    let name = device.to_string();
                    Microphone {
                        is_default: default.as_ref() == Some(&name),
                        name,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort_by_key(|microphone| !microphone.is_default);
    found
}

/// How loud the last stretch of sound was, from 0 to 1, shared with the meter. Each reading takes
/// the loudest sample since the one before.
#[derive(Debug, Default)]
pub struct Level(AtomicU32);

impl Level {
    pub fn note(&self, samples: &[f32]) {
        let loudest = samples
            .iter()
            .fold(0.0_f32, |most, sample| most.max(sample.abs()))
            .min(1.0);
        self.0.fetch_max(loudest.to_bits(), Ordering::AcqRel);
    }

    /// The loudest since the last reading, which starts the next one.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::AcqRel))
    }
}

/// Whether sound still comes from a device, shared with whoever records it.
#[derive(Debug)]
pub struct Listening {
    since: Instant,
    /// A microphone sends sound all the time, even in a quiet room. The PC's sound only comes
    /// while something plays.
    always_heard: bool,
    /// When sound last came and when the device last reported a problem, in milliseconds after
    /// `since`, or 0 for never.
    heard: AtomicU64,
    failed: AtomicU64,
    /// When this was last looked at, and since when its sound has been missing each time, or 0
    /// for not missing. In the same milliseconds.
    looked: AtomicU64,
    missing_since: AtomicU64,
}

impl Listening {
    pub fn microphone() -> Self {
        Self::new(true)
    }

    pub fn pc_sound() -> Self {
        Self::new(false)
    }

    fn new(always_heard: bool) -> Self {
        Self {
            since: Instant::now(),
            always_heard,
            heard: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            looked: AtomicU64::new(0),
            missing_since: AtomicU64::new(0),
        }
    }

    fn now(&self) -> u64 {
        self.since.elapsed().as_millis() as u64 + 1
    }

    /// Sound came.
    pub fn heard(&self) {
        self.heard.store(self.now(), Ordering::Release);
    }

    /// The device reported that it was unplugged, or is no longer the one Windows plays through.
    pub fn failed(&self) {
        self.failed.store(self.now(), Ordering::Release);
    }

    /// Whether the sound stopped coming, as when the device was unplugged. Looked at a few times
    /// a second while recording, since a device takes a moment to start again after the PC sleeps.
    pub fn is_lost(&self) -> bool {
        self.is_lost_at(self.now())
    }

    fn is_lost_at(&self, now: u64) -> bool {
        let missing = is_missing(
            self.always_heard,
            self.heard.load(Ordering::Acquire),
            self.failed.load(Ordering::Acquire),
            now,
        );
        let looked = self.looked.swap(now, Ordering::AcqRel);
        if !missing {
            self.missing_since.store(0, Ordering::Release);
            return false;
        }
        let since = self.missing_since.load(Ordering::Acquire);
        let slept = now.saturating_sub(looked) > SLEPT_AFTER;
        // One found lost before the PC slept stays lost until it's heard again.
        let was_lost = looked.saturating_sub(since) > LOST_AFTER;
        if since == 0 || (slept && !was_lost) {
            self.missing_since.store(now, Ordering::Release);
            return false;
        }
        now.saturating_sub(since) > LOST_AFTER
    }
}

/// A microphone is judged by its silence alone, because Windows also reports a problem when
/// another microphone becomes the default while this one goes on working. One that hasn't been
/// heard yet may only be slow to start.
fn is_missing(always_heard: bool, heard: u64, failed: u64, now: u64) -> bool {
    if always_heard {
        heard > 0 && now.saturating_sub(heard) > MISSING_AFTER
    } else {
        failed > 0 && heard <= failed + LAST_SOUND
    }
}

/// Turns a block of a device's frames into interleaved stereo. One channel is heard on both
/// sides, and channels past the second are left out.
pub fn to_stereo<T>(input: &[T], channels: usize, into: &mut Vec<f32>)
where
    T: Sample,
    f32: FromSample<T>,
{
    if channels == 0 {
        return;
    }
    for frame in input.chunks_exact(channels) {
        let left = f32::from_sample(frame[0]);
        let right = frame
            .get(1)
            .map_or(left, |sample| f32::from_sample(*sample));
        into.push(left);
        into.push(right);
    }
}

/// A microphone being listened to. Dropping it stops listening.
pub struct MicrophoneInput {
    _stream: cpal::Stream,
    sample_rate: u32,
    level: Arc<Level>,
    listening: Arc<Listening>,
    queue: Option<Consumer<f32>>,
}

impl MicrophoneInput {
    /// Starts listening to the microphone with this name, or Windows' default if it's `None` or
    /// gone.
    pub fn open(name: Option<&str>) -> Result<Self, String> {
        let host = cpal::default_host();
        let chosen = name.and_then(|name| {
            host.input_devices()
                .ok()?
                .find(|device| device.to_string() == name)
        });
        let device = chosen
            .or_else(|| host.default_input_device())
            .ok_or_else(|| "No microphone was found.".to_owned())?;
        Self::listen(&device, "microphone", false)
    }

    /// Starts listening to everything the PC plays through its default output, as a recording of
    /// the screen with its sound needs. Windows sends nothing while nothing plays, so whoever takes
    /// the sound has to fill the silence by the clock.
    pub fn open_pc_sound() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| "No sound output was found to record.".to_owned())?;
        Self::listen(&device, "PC sound", true)
    }

    fn listen(device: &cpal::Device, what: &str, output: bool) -> Result<Self, String> {
        let config = if output {
            device.default_output_config()
        } else {
            device.default_input_config()
        }
        .map_err(|error| format!("The {what} could not be read: {error}"))?;
        let sample_rate = config.sample_rate();
        let (producer, consumer) = RingBuffer::new(sample_rate as usize * QUEUE_SECONDS * CHANNELS);
        let level = Arc::new(Level::default());
        let listening = Arc::new(if output {
            Listening::pc_sound()
        } else {
            Listening::microphone()
        });
        let heard = (level.clone(), listening.clone());
        let format = config.sample_format();
        let config: cpal::StreamConfig = config.into();
        let stream = match format {
            SampleFormat::F32 => build::<f32>(device, config, producer, heard),
            SampleFormat::I16 => build::<i16>(device, config, producer, heard),
            SampleFormat::U16 => build::<u16>(device, config, producer, heard),
            SampleFormat::I32 => build::<i32>(device, config, producer, heard),
            format => Err(format!("The {what} uses an unsupported format: {format}")),
        }?;
        stream
            .play()
            .map_err(|error| format!("The {what} could not start: {error}"))?;
        Ok(Self {
            _stream: stream,
            sample_rate,
            level,
            listening,
            queue: Some(consumer),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn level(&self) -> Arc<Level> {
        self.level.clone()
    }

    pub fn listening(&self) -> Arc<Listening> {
        self.listening.clone()
    }

    /// Hands over the end of the queue the sound comes out of.
    pub fn take_queue(&mut self) -> Option<Consumer<f32>> {
        self.queue.take()
    }
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut producer: Producer<f32>,
    (level, listening): (Arc<Level>, Arc<Listening>),
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let mut stereo = Vec::new();
    let failing = listening.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                stereo.clear();
                to_stereo(data, channels, &mut stereo);
                level.note(&stereo);
                listening.heard();
                // Whole frames only, so the two sides never swap. A full queue means nobody is
                // taking sound, as while the recording bar only shows the meter.
                let room = producer.slots() / CHANNELS * CHANNELS;
                for sample in stereo.iter().take(room) {
                    let _ = producer.push(*sample);
                }
            },
            move |error| {
                // A gap in the sound is over as soon as it's reported.
                if error.kind() != cpal::ErrorKind::Xrun {
                    failing.failed();
                }
            },
            None,
        )
        .map_err(|error| format!("The sound could not be listened to: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a sound output, which GitHub's runners may not have"]
    fn the_pc_sound_can_be_listened_to() {
        let mut input = MicrophoneInput::open_pc_sound().expect("it opens");
        assert!(input.sample_rate() >= 8_000);
        assert!(input.take_queue().is_some());
    }

    /// Looks at a device ten times a second, as a recording does, and gives when it was lost.
    fn lost_at(listening: &Listening, from: u64, to: u64) -> Option<u64> {
        (from..to)
            .step_by(100)
            .find(|&now| listening.is_lost_at(now))
    }

    #[test]
    fn a_microphone_is_lost_once_its_sound_stops_coming() {
        let listening = Listening::microphone();
        assert_eq!(
            lost_at(&listening, 1, 60_000),
            None,
            "it may be slow to start"
        );
        listening.heard.store(60_000, Ordering::Release);
        listening.failed.store(59_000, Ordering::Release);
        assert_eq!(
            lost_at(&listening, 60_000, 60_500),
            None,
            "another microphone became the default, and this one goes on"
        );
        let lost = lost_at(&listening, 60_500, 70_000).expect("with no word from Windows");
        assert!((62_000..63_000).contains(&lost), "{lost}");
    }

    #[test]
    fn a_microphone_unplugged_while_the_pc_slept_is_lost_soon_after_it_wakes() {
        let listening = Listening::microphone();
        listening.heard.store(10_000, Ordering::Release);
        // The sound goes a moment before the PC is asleep, and the PC wakes much later.
        assert_eq!(lost_at(&listening, 10_000, 12_000), None);
        let lost = lost_at(&listening, 900_000, 910_000).expect("it never came back");
        assert!((902_000..903_000).contains(&lost), "{lost}");
        assert!(
            listening.is_lost_at(2_000_000),
            "and sleeping again doesn't bring it back"
        );
    }

    #[test]
    fn a_microphone_that_was_quiet_while_the_pc_slept_is_not_lost() {
        let mut listening = Listening::microphone();
        listening.heard();
        // The clock goes on while the PC sleeps, and the microphone starts again after it.
        listening.since = Instant::now()
            .checked_sub(std::time::Duration::from_secs(60))
            .expect("the PC has been on for a minute");
        assert!(!listening.is_lost(), "the first look after waking");
        listening.heard();
        assert!(!listening.is_lost());
    }

    #[test]
    fn the_pc_sound_is_lost_only_when_its_device_says_so() {
        let listening = Listening::pc_sound();
        listening.heard.store(10_000, Ordering::Release);
        assert_eq!(
            lost_at(&listening, 10_000, 60_000),
            None,
            "nothing plays, so nothing comes"
        );
        listening.failed.store(60_000, Ordering::Release);
        // What was on its way comes after.
        listening.heard.store(60_500, Ordering::Release);
        assert!(lost_at(&listening, 60_000, 70_000).is_some());
        listening.heard.store(70_000, Ordering::Release);
        assert_eq!(lost_at(&listening, 70_000, 80_000), None, "it carried on");
    }

    #[test]
    fn one_channel_is_heard_on_both_sides() {
        let mut out = Vec::new();
        to_stereo(&[0.25_f32, -0.5], 1, &mut out);
        assert_eq!(out, [0.25, 0.25, -0.5, -0.5]);
    }

    #[test]
    fn channels_past_the_second_are_left_out() {
        let mut out = Vec::new();
        to_stereo(&[0.1_f32, 0.2, 0.9, 0.9, 0.3, 0.4, 0.9, 0.9], 4, &mut out);
        assert_eq!(out, [0.1, 0.2, 0.3, 0.4]);
    }

    #[test]
    fn whole_numbers_become_the_same_loudness() {
        let mut out = Vec::new();
        to_stereo(&[i16::MAX, i16::MIN], 2, &mut out);
        assert!((out[0] - 1.0).abs() < 0.001);
        assert!((out[1] + 1.0).abs() < 0.001);
    }

    #[test]
    fn the_level_is_the_loudest_since_the_last_reading() {
        let level = Level::default();
        level.note(&[0.1, -0.6, 0.3]);
        level.note(&[0.2]);
        assert!((level.take() - 0.6).abs() < f32::EPSILON);
        assert_eq!(level.take(), 0.0);
        level.note(&[3.0]);
        assert_eq!(level.take(), 1.0, "it never reads past full");
    }
}
