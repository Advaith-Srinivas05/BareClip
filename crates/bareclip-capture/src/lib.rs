//! Recording what is on screen or in front of a camera: listing what can be recorded, and
//! capturing it. Both go through the same recorder.

mod app_sound;
mod camera;
mod recorder;
mod screen;
mod sources;
#[cfg(test)]
#[path = "../../test_folders.rs"]
mod test_folders;

pub use app_sound::AppSound;
pub use camera::{Camera, CameraCapture, CameraMode, CameraState, CameraView, cameras};
pub use recorder::{PictureSource, ScreenRecording, ScreenSettings, SoundFeed};
pub use screen::{Picture, ScreenCapture};
pub use sources::{Offered, Source, screens, windows};
