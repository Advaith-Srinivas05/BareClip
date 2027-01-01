use std::fmt;

use ffmpeg_next as ffmpeg;

#[derive(Debug)]
pub enum MediaError {
    Ffmpeg(ffmpeg::Error),
    Io(std::io::Error),
    /// Not one of the kinds of file BareClip opens, whatever its name says.
    UnknownKind,
    NoVideoStream,
    NoFrames,
    NothingToExport,
    SameInputAndOutput,
    CannotJoin(String),
    GapNeedsEncoder,
    Render(String),
    /// Tags a changed copy wouldn't keep.
    TagsLost(Vec<String>),
    /// The file's name, or a folder's on the way to it, isn't valid Unicode.
    BrokenName,
    /// Why a file's tags can't be changed.
    CannotChangeTags(&'static str),
    Cancelled,
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ffmpeg(error) => write!(f, "FFmpeg reported an error: {error}"),
            Self::Io(error) => write!(f, "The file could not be read or written: {error}"),
            Self::UnknownKind => {
                f.write_str("This isn't a kind of video, sound or picture BareClip can open.")
            }
            Self::NoVideoStream => f.write_str("This file has no video or sound."),
            Self::NoFrames => f.write_str("No video frames could be read from this file."),
            Self::NothingToExport => f.write_str("Add a video to the timeline before exporting."),
            Self::SameInputAndOutput => {
                f.write_str("Choose a different file name, so the original stays untouched.")
            }
            Self::CannotJoin(reason) => f.write_str(reason),
            Self::GapNeedsEncoder => f.write_str(
                "Dead space can't be written for this video's format. Remove the gaps to export it.",
            ),
            Self::Render(reason) => f.write_str(reason),
            Self::CannotChangeTags(reason) => f.write_str(reason),
            Self::TagsLost(names) => write!(
                f,
                "Other details in it would be lost: {}.",
                names.join(", ")
            ),
            Self::BrokenName => f.write_str(
                "The name of the file or its folder has a broken character in it. Rename it, then try again.",
            ),
            Self::Cancelled => f.write_str("Export cancelled."),
        }
    }
}

impl std::error::Error for MediaError {}

impl From<ffmpeg::Error> for MediaError {
    fn from(error: ffmpeg::Error) -> Self {
        Self::Ffmpeg(error)
    }
}

impl From<std::io::Error> for MediaError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
