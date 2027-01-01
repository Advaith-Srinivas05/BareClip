//! Audio mixing, playback and recording.

mod capture;
mod clean;
mod clock;
mod engine;
mod mix;
mod output;
mod record;
mod stretch;

pub use capture::{Level, Listening, Microphone, MicrophoneInput, microphones};
pub use clock::{RecordingClock, SoundGap};
pub use engine::SoundEngine;
pub use mix::{Bus, MixSpan, TimelineMix};
pub use record::SoundRecording;
