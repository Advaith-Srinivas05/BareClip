//! Project model and timeline rules. This crate has no video dependencies.

pub mod art;
pub mod canvas;
pub mod effects;
pub mod history;
pub mod motion;
pub mod picture;
pub mod picture_effects;
pub mod placement;
pub mod playback;
pub mod project;
pub mod sound;
pub mod speed;
pub mod splice;
pub mod srt;
#[cfg(test)]
#[path = "../../test_folders.rs"]
mod test_folders;
pub mod time;
pub mod timeline;
pub mod title;
pub mod tracks;
