//! Records pictures of the screen and any number of sound tracks into one video, at a steady
//! frame rate, written as it goes so a crash keeps what was recorded.
//!
//! Windows only sends a picture when something changes, so the last one is repeated until a new
//! one comes. It sends no sound at all while the PC is silent, so each sound track is kept up with
//! the clock by filling the gap with silence.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use bareclip_audio::{RecordingClock, SoundGap};
use bareclip_media::{
    BgraConverter, MediaError, Quality, RateChange, SOUND_CHANNELS, SOUND_RATE, ScreenPicture,
    SoundLabel, VideoFormat, VideoSettings, VideoWriter,
};
use rtrb::Consumer;

use crate::Picture;

/// How far a sound track may fall behind the clock, in seconds, before silence fills it. More
/// than the sound card's own delay, so real sound that is merely late isn't mistaken for silence.
const SILENCE_AFTER: f64 = 0.2;
/// How far behind the clock silence brings a track, leaving room for sound already on its way.
const SILENCE_UP_TO: f64 = 0.1;
/// How often the recording looks for new pictures and sound when it isn't due a frame.
const LOOK_EVERY: Duration = Duration::from_millis(4);

/// Where the pictures come from: the screen, or something standing in for it in tests.
pub trait PictureSource: Send {
    /// The newest picture and how many have arrived so far, if any has.
    fn latest(&self) -> Option<(Picture, u64)>;
    /// The size it started at.
    fn size(&self) -> (u32, u32);
    /// Whether what it shows is gone for good, as a window that was closed is.
    fn is_gone(&self) -> bool {
        false
    }
}

/// One sound track to record: stereo at `rate` coming out of `queue`.
pub struct SoundFeed {
    pub queue: Consumer<f32>,
    pub rate: u32,
    /// What the track is called in the file, such as "PC sound" or "Microphone".
    pub name: String,
    /// Starts silenced. The track is still made, so it can be heard later on.
    pub muted: bool,
}

/// How the screen is recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenSettings {
    pub frame_rate: u32,
    /// The video's size, or `None` for the size of what is recorded.
    pub size: Option<(u32, u32)>,
    pub quality: Quality,
}

impl Default for ScreenSettings {
    fn default() -> Self {
        Self {
            frame_rate: 30,
            size: None,
            quality: Quality::Balanced,
        }
    }
}

#[derive(Debug, Default)]
struct Control {
    paused: AtomicBool,
    stop: AtomicBool,
    /// What is being recorded is gone, so its last picture is repeated from then on.
    gone: AtomicBool,
    frames: AtomicU64,
    /// One for each sound track, in order.
    muted: Vec<AtomicBool>,
}

/// A screen recording under way. Dropping it without stopping finishes the file anyway.
pub struct ScreenRecording {
    control: Arc<Control>,
    frame_rate: u32,
    worker: Option<JoinHandle<Result<f64, MediaError>>>,
}

/// H.264 needs even sizes.
fn even((width, height): (u32, u32)) -> (u32, u32) {
    ((width & !1).max(2), (height & !1).max(2))
}

/// One sound track on its way into the file.
struct TrackIn {
    feed: SoundFeed,
    change: Option<RateChange>,
    /// Frames written, at `SOUND_RATE`.
    written: u64,
    heard: Vec<f32>,
    gap: SoundGap,
}

impl ScreenRecording {
    /// Starts recording. Anything already waiting in the sound queues was heard before this
    /// started, so it is left out. Fails if the file can't be made or no encoder works.
    ///
    /// Started `paused`, it opens the file and encoder but records nothing until
    /// `set_paused(false)`. Opening an encoder can take a second, so this lets a recording begin
    /// at an exact moment, such as when a video starts to move.
    pub fn start(
        path: &Path,
        pictures: Box<dyn PictureSource>,
        sounds: Vec<SoundFeed>,
        settings: ScreenSettings,
        paused: bool,
    ) -> Result<Self, MediaError> {
        let control = Arc::new(Control {
            paused: AtomicBool::new(paused),
            muted: sounds
                .iter()
                .map(|feed| AtomicBool::new(feed.muted))
                .collect(),
            ..Control::default()
        });
        let (ready, started) = mpsc::channel();
        let path = path.to_owned();
        let shared = control.clone();
        let worker = thread::spawn(move || {
            let size = even(settings.size.unwrap_or_else(|| pictures.size()));
            let fps = settings.frame_rate.max(1);
            let video = VideoSettings {
                width: size.0,
                height: size.1,
                frame_rate: (fps as i32, 1),
                sound_tracks: sounds
                    .iter()
                    .map(|feed| SoundLabel {
                        title: Some(feed.name.clone()),
                        language: None,
                    })
                    .collect(),
                quality: settings.quality,
                format: VideoFormat::H264,
            };
            let opened = VideoWriter::create_growing(&path, &video).and_then(|writer| {
                let tracks = sounds
                    .into_iter()
                    .map(|mut feed| {
                        while feed.queue.pop().is_ok() {}
                        let change = (feed.rate != SOUND_RATE)
                            .then(|| RateChange::new(feed.rate, SOUND_RATE))
                            .transpose()?;
                        Ok(TrackIn {
                            feed,
                            change,
                            written: 0,
                            heard: Vec::new(),
                            gap: SoundGap::default(),
                        })
                    })
                    .collect::<Result<Vec<_>, MediaError>>()?;
                let black = BgraConverter::new(size, size)?.convert(
                    &vec![0; size.0 as usize * size.1 as usize * 4],
                    size.0 as usize * 4,
                )?;
                Ok((writer, tracks, black))
            });
            let (writer, tracks, black) = match opened {
                Ok(opened) => {
                    let _ = ready.send(Ok(()));
                    opened
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return Err(MediaError::Cancelled);
                }
            };
            record(
                Recorder {
                    writer,
                    tracks,
                    black,
                    pictures,
                    size,
                    fps,
                    converter: None,
                    last_count: 0,
                    shown_any: false,
                },
                &shared,
            )
        });
        match started.recv() {
            Ok(Ok(())) => Ok(Self {
                control,
                frame_rate: settings.frame_rate.max(1),
                worker: Some(worker),
            }),
            Ok(Err(error)) => {
                let _ = worker.join();
                Err(error)
            }
            Err(_) => Err(MediaError::Cancelled),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.control.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.control.paused.load(Ordering::Acquire)
    }

    /// Silences a sound track from now on, or lets it be heard again. Silence is still written,
    /// so the track stays in step with the picture.
    pub fn set_muted(&self, track: usize, muted: bool) {
        if let Some(flag) = self.control.muted.get(track) {
            flag.store(muted, Ordering::Release);
        }
    }

    /// Whether a sound track is silenced. A track that doesn't exist counts as silent.
    pub fn is_muted(&self, track: usize) -> bool {
        self.control
            .muted
            .get(track)
            .is_none_or(|flag| flag.load(Ordering::Acquire))
    }

    /// How long the recording is so far, pauses left out.
    pub fn seconds(&self) -> f64 {
        self.control.frames.load(Ordering::Acquire) as f64 / f64::from(self.frame_rate)
    }

    /// Whether it ended by itself, as when the disk fills up. `stop` says why, and what was
    /// recorded until then is in the file.
    pub fn has_ended(&self) -> bool {
        self.worker.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Whether what it records is gone for good, as a window that was closed is. The recording
    /// goes on with the last picture.
    pub fn source_gone(&self) -> bool {
        self.control.gone.load(Ordering::Acquire)
    }

    /// Writes what is still waiting and finishes the file. Gives its length in seconds.
    pub fn stop(mut self) -> Result<f64, MediaError> {
        self.finish()
    }

    fn finish(&mut self) -> Result<f64, MediaError> {
        self.control.stop.store(true, Ordering::Release);
        match self.worker.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            _ => Err(MediaError::Render(
                "The recording stopped unexpectedly.".to_owned(),
            )),
        }
    }
}

impl Drop for ScreenRecording {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.finish();
        }
    }
}

/// Everything the recording's thread works with.
struct Recorder {
    writer: VideoWriter,
    tracks: Vec<TrackIn>,
    black: ScreenPicture,
    pictures: Box<dyn PictureSource>,
    size: (u32, u32),
    fps: u32,
    /// Converts pictures of one size, which changes if a window does.
    converter: Option<(BgraConverter, (u32, u32))>,
    last_count: u64,
    shown_any: bool,
}

impl Recorder {
    /// Writes the next frame: a new picture if one came, or the last one again.
    fn write_frame(&mut self) -> Result<(), MediaError> {
        let newest = self
            .pictures
            .latest()
            .filter(|(_, count)| *count != self.last_count);
        let Some((picture, count)) = newest else {
            return if self.shown_any {
                self.writer.repeat_picture()
            } else {
                self.writer.write_picture(&self.black.view())
            };
        };
        self.last_count = count;
        let from = (picture.width, picture.height);
        if self
            .converter
            .as_ref()
            .is_none_or(|(_, size)| *size != from)
        {
            self.converter = Some((BgraConverter::new(from, self.size)?, from));
        }
        let Some((converter, _)) = &mut self.converter else {
            return Ok(());
        };
        let converted = converter.convert(&picture.bgra, picture.width as usize * 4)?;
        self.shown_any = true;
        self.writer.write_picture(&converted.view())
    }

    /// Writes whatever sound has arrived, or throws it away while paused, and fills silence
    /// where a track has fallen behind `recorded` seconds. Sound that starts again after a gap is
    /// put where it was heard, since that silence stops short of the clock. A muted track gets
    /// silence as long as what was heard.
    fn write_sound(
        &mut self,
        paused: bool,
        recorded: f64,
        muted: &[AtomicBool],
    ) -> Result<(), MediaError> {
        for (index, track) in self.tracks.iter_mut().enumerate() {
            track.heard.clear();
            while let Ok(sample) = track.feed.queue.pop() {
                track.heard.push(sample);
            }
            if paused {
                continue;
            }
            if track.heard.is_empty() {
                track.gap.nothing_came(recorded);
            } else {
                let samples = match &mut track.change {
                    Some(change) => change.run(&track.heard)?,
                    None => track.heard.clone(),
                };
                let whole = samples.len() / SOUND_CHANNELS * SOUND_CHANNELS;
                let silence =
                    (track.gap).silence_before(recorded, whole / SOUND_CHANNELS, track.written);
                self.writer.write_silence(index, silence)?;
                track.written += silence as u64;
                if muted
                    .get(index)
                    .is_some_and(|flag| flag.load(Ordering::Acquire))
                {
                    self.writer.write_silence(index, whole / SOUND_CHANNELS)?;
                } else {
                    self.writer.write_sound(index, &samples[..whole])?;
                }
                track.written += (whole / SOUND_CHANNELS) as u64;
            }
            let rate = f64::from(SOUND_RATE);
            let behind = recorded * rate - track.written as f64;
            if behind > SILENCE_AFTER * rate {
                let fill = (behind - SILENCE_UP_TO * rate) as usize;
                self.writer.write_silence(index, fill)?;
                track.written += fill as u64;
            }
        }
        Ok(())
    }
}

fn record(mut recorder: Recorder, control: &Control) -> Result<f64, MediaError> {
    let mut clock = RecordingClock::start();
    let mut frames: u64 = 0;
    loop {
        let stopping = control.stop.load(Ordering::Acquire);
        let paused = control.paused.load(Ordering::Acquire);
        if recorder.pictures.is_gone() {
            control.gone.store(true, Ordering::Release);
        }
        let recorded = clock.recorded(paused);
        if !paused {
            // Every frame due by now, so a slow moment is caught up with repeats.
            let due = (recorded * f64::from(recorder.fps)).floor() as u64 + 1;
            while frames < due {
                recorder.write_frame()?;
                frames += 1;
                control.frames.store(frames, Ordering::Release);
            }
        }
        // Looked at again, because writing pictures takes a while and sound kept coming.
        recorder.write_sound(paused, clock.recorded(paused), &control.muted)?;
        if stopping {
            break;
        }
        thread::sleep(LOOK_EVERY);
    }
    recorder.writer.finish()?;
    Ok(frames as f64 / f64::from(recorder.fps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_folders::test_folder;
    use rtrb::RingBuffer;
    use std::{path::PathBuf, sync::Mutex, time::Instant};

    /// Stands in for the screen: a picture whose colour changes when told to.
    struct MadeUp {
        latest: Arc<Mutex<Option<(Picture, u64)>>>,
        size: (u32, u32),
    }

    impl PictureSource for MadeUp {
        fn latest(&self) -> Option<(Picture, u64)> {
            self.latest.lock().ok()?.clone()
        }

        fn size(&self) -> (u32, u32) {
            self.size
        }
    }

    fn show(
        latest: &Mutex<Option<(Picture, u64)>>,
        (width, height): (u32, u32),
        [b, g, r]: [u8; 3],
    ) {
        let mut latest = latest.lock().expect("not poisoned");
        let count = latest.as_ref().map_or(0, |(_, count)| count + 1);
        *latest = Some((
            Picture {
                width,
                height,
                bgra: [b, g, r, 255].repeat((width * height) as usize),
            },
            count,
        ));
    }

    fn folder(name: &str) -> PathBuf {
        let folder = test_folder("bareclip-screen-recording-tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("the folder can be made");
        folder
    }

    #[test]
    fn a_recording_keeps_its_frame_rate_and_its_sound_in_step() {
        let path = folder("steady").join("screen.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (321, 181), [200, 40, 90]);
        let pictures = Box::new(MadeUp {
            latest: latest.clone(),
            size: (321, 181),
        });
        // One track with steady sound, and one that stays silent, as the PC does when nothing
        // plays.
        let (mut talking, heard) = RingBuffer::new(44_100 * 8);
        let (_quiet, silent) = RingBuffer::<f32>::new(16);
        let sounds = vec![
            SoundFeed {
                queue: heard,
                rate: 44_100,
                name: "Microphone".to_owned(),
                muted: false,
            },
            SoundFeed {
                queue: silent,
                rate: 48_000,
                name: "PC sound".to_owned(),
                muted: false,
            },
        ];
        let recording =
            ScreenRecording::start(&path, pictures, sounds, ScreenSettings::default(), false)
                .expect("it starts");
        let started = Instant::now();
        let mut fed = 0_u64;
        while started.elapsed() < Duration::from_secs(2) {
            let due = (started.elapsed().as_secs_f64() * 44_100.0) as u64;
            while fed < due {
                let _ = talking.push(0.2);
                let _ = talking.push(0.2);
                fed += 1;
            }
            if started.elapsed() > Duration::from_secs(1) {
                show(&latest, (321, 181), [20, 200, 40]);
            }
            thread::sleep(Duration::from_millis(10));
        }
        let seconds = recording.stop().expect("it finishes");
        assert!((seconds - 2.0).abs() < 0.15, "{seconds} s");

        let info = bareclip_media::probe(&path).expect("it can be read");
        assert_eq!((info.video.width, info.video.height), (320, 180));
        assert_eq!(info.audio.len(), 2);
        let (frames, picture_seconds, sound_seconds) = streams_of(&path);
        let rate = f64::from(frames) / picture_seconds;
        assert!((rate - 30.0).abs() < 1.5, "{rate} frames a second");
        for seconds in sound_seconds {
            assert!(
                (seconds - picture_seconds).abs() < 0.3,
                "a sound track runs {seconds} s against {picture_seconds} s of picture"
            );
        }
    }

    #[test]
    fn a_recording_whose_file_cant_be_written_any_more_says_it_has_ended_and_keeps_the_rest() {
        let path = folder("ended").join("screen.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (160, 90), [0, 0, 255]);
        let recording = ScreenRecording::start(
            &path,
            Box::new(MadeUp {
                latest,
                size: (160, 90),
            }),
            Vec::new(),
            ScreenSettings::default(),
            false,
        )
        .expect("it starts");
        thread::sleep(Duration::from_millis(3000));
        assert!(!recording.has_ended());

        // Locked by someone else, the file refuses every write, as a full disk does.
        let lock = std::fs::File::open(&path).expect("it can be opened");
        lock.lock().expect("it can be locked");
        let started = Instant::now();
        while !recording.has_ended() {
            assert!(started.elapsed() < Duration::from_secs(20), "never ended");
            thread::sleep(Duration::from_millis(20));
        }
        drop(lock);
        recording.stop().expect_err("it says why");
        let info = bareclip_media::probe(&path).expect("it can be read");
        assert!(info.duration.as_seconds() > 1.0, "{:?}", info.duration);
    }

    #[test]
    fn a_picture_source_that_goes_wrong_ends_the_recording() {
        let path = folder("bad-picture").join("screen.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (160, 90), [0, 0, 255]);
        let recording = ScreenRecording::start(
            &path,
            Box::new(MadeUp {
                latest: latest.clone(),
                size: (160, 90),
            }),
            Vec::new(),
            ScreenSettings::default(),
            false,
        )
        .expect("it starts");
        thread::sleep(Duration::from_millis(300));
        assert!(!recording.has_ended());
        show(&latest, (0, 0), [0, 0, 255]);
        let started = Instant::now();
        while !recording.has_ended() {
            assert!(started.elapsed() < Duration::from_secs(20), "never ended");
            thread::sleep(Duration::from_millis(20));
        }
        recording.stop().expect_err("it says why");
    }

    /// How many pictures a file has, how long its picture runs, and how long each sound track
    /// runs, read straight from its packets.
    fn streams_of(path: &Path) -> (u32, f64, Vec<f64>) {
        use ffmpeg_next::{format, media::Type};
        let mut input = format::input(path).expect("it opens");
        let kinds: Vec<(Type, f64)> = input
            .streams()
            .map(|stream| (stream.parameters().medium(), f64::from(stream.time_base())))
            .collect();
        let mut ends = vec![0.0_f64; kinds.len()];
        let mut frames = 0;
        for (stream, packet) in input.packets() {
            let index = stream.index();
            let (kind, base) = kinds[index];
            if kind == Type::Video {
                frames += 1;
            }
            let end = (packet.pts().unwrap_or(0) + packet.duration()) as f64 * base;
            ends[index] = ends[index].max(end);
        }
        let picture = kinds
            .iter()
            .zip(&ends)
            .find(|((kind, _), _)| *kind == Type::Video)
            .map_or(0.0, |(_, end)| *end);
        let sound = kinds
            .iter()
            .zip(&ends)
            .filter(|((kind, _), _)| *kind == Type::Audio)
            .map(|(_, end)| *end)
            .collect();
        (frames, picture, sound)
    }

    #[test]
    fn a_paused_stretch_is_left_out_of_picture_and_sound() {
        let path = folder("paused").join("screen.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (160, 90), [0, 0, 255]);
        let (_feeding, queue) = RingBuffer::<f32>::new(16);
        let recording = ScreenRecording::start(
            &path,
            Box::new(MadeUp {
                latest,
                size: (160, 90),
            }),
            vec![SoundFeed {
                queue,
                rate: 48_000,
                name: "PC sound".to_owned(),
                muted: false,
            }],
            ScreenSettings::default(),
            false,
        )
        .expect("it starts");
        thread::sleep(Duration::from_millis(700));
        recording.set_paused(true);
        thread::sleep(Duration::from_millis(1000));
        recording.set_paused(false);
        thread::sleep(Duration::from_millis(700));
        let seconds = recording.stop().expect("it finishes");
        assert!((seconds - 1.4).abs() < 0.2, "{seconds} s");
        let info = bareclip_media::probe(&path).expect("it can be read");
        assert!((info.duration.as_seconds() - 1.4).abs() < 0.3);
    }

    #[test]
    fn a_recording_started_paused_holds_nothing_until_it_goes_on() {
        let path = folder("started-paused").join("camera.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (160, 90), [0, 0, 255]);
        let (mut talking, queue) = RingBuffer::new(48_000 * 8);
        let recording = ScreenRecording::start(
            &path,
            Box::new(MadeUp {
                latest,
                size: (160, 90),
            }),
            vec![SoundFeed {
                queue,
                rate: 48_000,
                name: "Microphone".to_owned(),
                muted: false,
            }],
            ScreenSettings::default(),
            true,
        )
        .expect("it starts");
        // Sound heard while waiting is left out, like a pause.
        for _ in 0..48_000 {
            let _ = talking.push(0.5);
            let _ = talking.push(0.5);
        }
        thread::sleep(Duration::from_millis(600));
        assert!(recording.is_paused());
        assert_eq!(recording.seconds(), 0.0, "nothing yet");
        recording.set_paused(false);
        thread::sleep(Duration::from_millis(700));
        let seconds = recording.stop().expect("it finishes");
        assert!((seconds - 0.7).abs() < 0.15, "{seconds} s");
        assert!(
            loudest_between(&path, 0.0, 10.0) < 0.01,
            "the sound from before it went on is gone"
        );
    }

    /// Windows sends nothing while the PC is silent, then sound in pieces of 10 ms.
    #[test]
    fn sound_that_starts_after_silence_is_where_it_was_heard() {
        let path = folder("late-sound").join("screen.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (160, 90), [0, 0, 255]);
        let (mut playing, queue) = RingBuffer::new(48_000 * 8);
        let recording = ScreenRecording::start(
            &path,
            Box::new(MadeUp {
                latest,
                size: (160, 90),
            }),
            vec![SoundFeed {
                queue,
                rate: 48_000,
                name: "PC sound".to_owned(),
                muted: false,
            }],
            ScreenSettings::default(),
            false,
        )
        .expect("it starts");
        let started = Instant::now();
        let mut began = Vec::new();
        for silence in [730, 410, 905, 120] {
            thread::sleep(Duration::from_millis(silence));
            began.push(started.elapsed().as_secs_f64());
            let beep = Instant::now();
            let mut fed = 0;
            while fed < 15 {
                thread::sleep(Duration::from_millis(1));
                while fed < 15 && beep.elapsed() >= Duration::from_millis(10 * (fed + 1)) {
                    for at in 0..480 {
                        let sample = if at % 48 < 24 { 0.5 } else { -0.5 };
                        let _ = playing.push(sample);
                        let _ = playing.push(sample);
                    }
                    fed += 1;
                }
            }
        }
        thread::sleep(Duration::from_millis(300));
        recording.stop().expect("it finishes");

        let heard = starts_of_sound(&path);
        assert_eq!(heard.len(), began.len(), "{heard:?} against {began:?}");
        for (heard, began) in heard.iter().zip(&began) {
            assert!(
                (heard - began).abs() < 0.05,
                "heard at {heard} s rather than {began} s"
            );
        }
    }

    /// When a file's sound starts after at least 60 ms of silence, each time, in seconds.
    fn starts_of_sound(path: &Path) -> Vec<f64> {
        use bareclip_media::{AudioPreview, AudioStep};
        let mut sound = AudioPreview::open(path, SOUND_RATE).expect("it opens");
        let mut starts = Vec::new();
        let mut last_loud = -1.0;
        loop {
            match sound.next_step().expect("it decodes") {
                AudioStep::Chunk(chunk) => {
                    for (index, pair) in chunk.samples.as_chunks::<2>().0.iter().enumerate() {
                        let frame = chunk.start_frame + index as i64;
                        let at = frame as f64 / f64::from(SOUND_RATE);
                        if pair[0].abs() > 0.2 {
                            if at - last_loud > 0.06 {
                                starts.push(at);
                            }
                            last_loud = at;
                        }
                    }
                }
                AudioStep::Pending => {}
                AudioStep::End => return starts,
            }
        }
    }

    #[test]
    fn a_recording_says_when_what_it_shows_is_gone_and_goes_on() {
        struct Closing(MadeUp, Arc<AtomicBool>);
        impl PictureSource for Closing {
            fn latest(&self) -> Option<(Picture, u64)> {
                self.0.latest()
            }

            fn size(&self) -> (u32, u32) {
                self.0.size()
            }

            fn is_gone(&self) -> bool {
                self.1.load(Ordering::Acquire)
            }
        }
        let path = folder("gone").join("screen.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (160, 90), [0, 0, 255]);
        let size = (160, 90);
        let gone = Arc::new(AtomicBool::new(false));
        let pictures = Box::new(Closing(MadeUp { latest, size }, gone.clone()));
        let settings = ScreenSettings::default();
        let recording =
            ScreenRecording::start(&path, pictures, Vec::new(), settings, false).expect("starts");
        thread::sleep(Duration::from_millis(200));
        assert!(!recording.source_gone());
        gone.store(true, Ordering::Release);
        thread::sleep(Duration::from_millis(500));
        assert!(recording.source_gone() && !recording.has_ended());
        let seconds = recording.stop().expect("it finishes");
        assert!(seconds > 0.5, "{seconds} s");
    }

    /// The loudest sample of a file's first sound track between two times, in seconds.
    fn loudest_between(path: &Path, from: f64, to: f64) -> f32 {
        use ffmpeg_next::{codec, frame, media::Type};
        let mut input = ffmpeg_next::format::input(path).expect("it opens");
        let stream = input.streams().best(Type::Audio).expect("it has sound");
        let index = stream.index();
        let base = f64::from(stream.time_base());
        let mut decoder = codec::context::Context::from_parameters(stream.parameters())
            .and_then(|context| context.decoder().audio())
            .expect("the sound can be decoded");
        let mut peak = 0.0_f32;
        let mut heard = frame::Audio::empty();
        let mut take = |decoder: &mut ffmpeg_next::decoder::Audio, peak: &mut f32| {
            while decoder.receive_frame(&mut heard).is_ok() {
                let at = heard.pts().unwrap_or(0) as f64 * base;
                if at < from || at >= to {
                    continue;
                }
                for plane in 0..heard.planes() {
                    for sample in heard.plane::<f32>(plane) {
                        *peak = peak.max(sample.abs());
                    }
                }
            }
        };
        for (stream, packet) in input.packets() {
            if stream.index() == index {
                decoder.send_packet(&packet).expect("the packet is taken");
                take(&mut decoder, &mut peak);
            }
        }
        decoder.send_eof().expect("the end is taken");
        take(&mut decoder, &mut peak);
        peak
    }

    #[test]
    fn a_muted_track_records_silence_until_it_is_heard_again() {
        let path = folder("muted").join("screen.mp4");
        let latest = Arc::new(Mutex::new(None));
        show(&latest, (160, 90), [0, 0, 255]);
        let (mut talking, queue) = RingBuffer::new(48_000 * 8);
        let recording = ScreenRecording::start(
            &path,
            Box::new(MadeUp {
                latest,
                size: (160, 90),
            }),
            vec![SoundFeed {
                queue,
                rate: 48_000,
                name: "Microphone".to_owned(),
                muted: true,
            }],
            ScreenSettings::default(),
            false,
        )
        .expect("it starts");
        assert!(recording.is_muted(0));
        assert!(
            recording.is_muted(1),
            "a track that doesn't exist is silent"
        );
        let started = Instant::now();
        let mut fed = 0_u64;
        let mut unmuted = false;
        while started.elapsed() < Duration::from_millis(2200) {
            let due = (started.elapsed().as_secs_f64() * 48_000.0) as u64;
            while fed < due {
                let tone = (fed as f32 * 440.0 / 48_000.0 * std::f32::consts::TAU).sin() * 0.5;
                let _ = talking.push(tone);
                let _ = talking.push(tone);
                fed += 1;
            }
            if !unmuted && started.elapsed() > Duration::from_millis(1100) {
                recording.set_muted(0, false);
                unmuted = true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!recording.is_muted(0));
        recording.stop().expect("it finishes");
        let muted = loudest_between(&path, 0.1, 0.8);
        let heard = loudest_between(&path, 1.5, 2.0);
        assert!(muted < 0.01, "{muted} while muted");
        assert!(heard > 0.2, "{heard} once heard again");
        let (_, picture_seconds, sound_seconds) = streams_of(&path);
        assert!((sound_seconds[0] - picture_seconds).abs() < 0.3);
    }

    #[test]
    #[ignore = "needs a desktop session, which GitHub's runners may not give"]
    fn a_real_window_is_recorded_in_its_own_colours() {
        use std::sync::atomic::AtomicBool;
        let stop = Arc::new(AtomicBool::new(false));
        let window = crate::screen::tests::coloured_window([200, 40, 90], stop.clone())
            .recv_timeout(Duration::from_secs(10))
            .expect("the window shows");
        let capture = crate::ScreenCapture::start(crate::Source::Window(window), false)
            .expect("capture starts");
        let path = folder("real").join("window.mp4");
        let recording = ScreenRecording::start(
            &path,
            Box::new(capture),
            Vec::new(),
            ScreenSettings::default(),
            false,
        )
        .expect("it starts");
        thread::sleep(Duration::from_millis(1500));
        let seconds = recording.stop().expect("it finishes");
        stop.store(true, Ordering::Release);

        // The colour the converter makes of it, which the file should hold, give or take what
        // compression changes.
        let wanted = BgraConverter::new((16, 16), (16, 16))
            .expect("it opens")
            .convert(&[90, 40, 200, 255].repeat(256), 64)
            .expect("it converts");
        let wanted = wanted.view();
        let wanted = [wanted.y[0], wanted.u[0], wanted.v[0]];
        let mut reader = bareclip_media::PictureReader::open(&path).expect("it opens");
        let mut last = None;
        while let Some(picture) = reader.next_picture().expect("it decodes") {
            last = Some(picture);
        }
        let last = last.expect("there are pictures");
        let view = last.view();
        let (width, height) = last.size();
        let middle = (height / 2) as usize;
        let at = middle * view.y_stride + (width / 2) as usize;
        let chroma = (middle / 2) * view.uv_stride + (width / 4) as usize;
        let got = [view.y[at], view.u[chroma], view.v[chroma]];
        for (got, wanted) in got.iter().zip(wanted) {
            assert!(
                i32::from(*got).abs_diff(i32::from(wanted)) <= 6,
                "{got:?} against {wanted:?}"
            );
        }
        assert!(seconds > 1.2, "{seconds} s");
    }

    #[test]
    fn nothing_shown_yet_records_black_rather_than_failing() {
        let path = folder("black").join("screen.mp4");
        let recording = ScreenRecording::start(
            &path,
            Box::new(MadeUp {
                latest: Arc::new(Mutex::new(None)),
                size: (64, 64),
            }),
            Vec::new(),
            ScreenSettings::default(),
            false,
        )
        .expect("it starts");
        thread::sleep(Duration::from_millis(500));
        recording.stop().expect("it finishes");
        assert!(bareclip_media::probe(&path).is_ok());
    }
}
