//! Opens files for FFmpeg. It takes names as UTF-8 and the crate that calls it panics on one it
//! can't write that way, but Windows allows them, such as a name cut in the middle of an emoji.
//!
//! FFmpeg goes by what is in a file and not by its name, and some of the kinds it knows are lists
//! of other files to open, which can be on a network. So a file is opened as one of the kinds
//! below or not at all.

use std::{fs::File, path::Path};

use ffmpeg_next::{
    Dictionary, Error,
    error::EINVAL,
    format::{
        self,
        context::{Input, Output, StreamIo},
    },
};

use crate::error::MediaError;

/// FFmpeg's names for the kinds of file that hold their own picture and sound. The names are of
/// what can be inside, so this goes well past the extensions the app offers: a camera's `.mp4`
/// can really be a transport stream, and any file can be dropped on the editor. Nothing here may
/// open a file or address named inside another, as `dash`, `hls`, `concat`, `imf` and `sdp` do.
const KINDS: &[&str] = &[
    // Video files.
    "mov",
    "matroska",
    "avi",
    "mpegts",
    "mpeg",
    "asf",
    "flv",
    "live_flv",
    "kux",
    "ogg",
    "mxf",
    "gxf",
    "nut",
    "dv",
    "wtv",
    "rm",
    "nsv",
    "pva",
    "ty",
    "nuv",
    "swf",
    "ivf",
    "bink",
    "smk",
    "flic",
    // Security cameras.
    "dhav",
    "hxvs",
    "ifv",
    "luodat",
    // Pictures one after another with no container.
    "h264",
    "hevc",
    "vvc",
    "evc",
    "obu",
    "av1",
    "apv",
    "m4v",
    "mpegvideo",
    "mjpeg",
    "h261",
    "h263",
    "vc1",
    "dirac",
    "dnxhd",
    "cavsvideo",
    "yuv4mpegpipe",
    // Sound.
    "mp3",
    "aac",
    "loas",
    "ac3",
    "eac3",
    "ac4",
    "dts",
    "dtshd",
    "truehd",
    "mlp",
    "spdif",
    "wav",
    "w64",
    "xwma",
    "aiff",
    "caf",
    "au",
    "voc",
    "iff",
    "sox",
    "flac",
    "wv",
    "ape",
    "tta",
    "tak",
    "shn",
    "mpc",
    "mpc8",
    "amr",
    "amrnb",
    "amrwb",
    "dsf",
    "oma",
    "qoa",
    "aa",
    "iamf",
    // Images.
    "image2",
    "gif",
    "apng",
    "webp_anim",
    "jpegxl_anim",
    "ico",
    "bmp_pipe",
    "cri_pipe",
    "dds_pipe",
    "dpx_pipe",
    "exr_pipe",
    "gem_pipe",
    "gif_pipe",
    "hdr_pipe",
    "j2k_pipe",
    "jpeg_pipe",
    "jpegls_pipe",
    "jpegxl_pipe",
    "jpegxs_pipe",
    "pam_pipe",
    "pbm_pipe",
    "pcx_pipe",
    "pfm_pipe",
    "pgm_pipe",
    "pgmyuv_pipe",
    "pgx_pipe",
    "phm_pipe",
    "photocd_pipe",
    "pictor_pipe",
    "png_pipe",
    "ppm_pipe",
    "psd_pipe",
    "qdraw_pipe",
    "qoi_pipe",
    "sgi_pipe",
    "sunrast_pipe",
    "svg_pipe",
    "tiff_pipe",
    "vbn_pipe",
    "webp_pipe",
    "xbm_pipe",
    "xpm_pipe",
    "xwd_pipe",
];

/// Opens any file Windows can, if it is one of the kinds BareClip opens. One FFmpeg can't be given
/// the name of is opened here instead and read for it. It isn't told the name at all, because a
/// repaired one could be another file's.
pub(crate) fn input(path: &Path) -> Result<Input, MediaError> {
    let mut options = Dictionary::new();
    options.set("format_whitelist", &KINDS.join(","));
    let opened = if path.to_str().is_some() {
        format::input_with_dictionary(path, options)
    } else {
        let file = StreamIo::from_read_seek(File::open(path)?)?;
        format::input_from_stream(file, None, Some(options))
    };
    opened.map_err(|error| match error {
        // What FFmpeg says of a kind left out of the list.
        Error::Other { errno: EINVAL } => MediaError::UnknownKind,
        error => error.into(),
    })
}

pub(crate) fn output(path: &Path) -> Result<Output, MediaError> {
    writable(path)?;
    Ok(format::output(path)?)
}

pub(crate) fn output_as(path: &Path, muxer: &str) -> Result<Output, MediaError> {
    writable(path)?;
    Ok(format::output_as(path, muxer)?)
}

fn writable(path: &Path) -> Result<(), MediaError> {
    path.to_str().map(|_| ()).ok_or(MediaError::BrokenName)
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use ffmpeg_next::ffi;

    use super::*;

    /// Every name FFmpeg's readers go by. One can have several.
    fn known() -> Vec<String> {
        let mut names = Vec::new();
        let mut place = std::ptr::null_mut();
        loop {
            // SAFETY: FFmpeg keeps its place in `place`, and gives static entries, then null.
            let Some(reader) = (unsafe { ffi::av_demuxer_iterate(&mut place).as_ref() }) else {
                return names;
            };
            // SAFETY: every reader has a static, nul-terminated name.
            let name = unsafe { CStr::from_ptr(reader.name) }.to_str().unwrap();
            names.extend(name.split(',').map(str::to_owned));
        }
    }

    #[test]
    fn every_kind_listed_is_one_ffmpeg_knows() {
        let known = known();
        for kind in KINDS {
            assert!(known.iter().any(|name| name == kind), "{kind}");
        }
    }

    #[test]
    fn no_kind_that_opens_other_files_is_listed() {
        for kind in [
            "dash",
            "hls",
            "concat",
            "imf",
            "sdp",
            "rtsp",
            "rtp",
            "sap",
            "lavfi",
            "vapoursynth",
        ] {
            assert!(!KINDS.contains(&kind), "{kind}");
        }
    }
}
