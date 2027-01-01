//! Which paths lead to another computer. Windows offers the user's sign-in to any computer it
//! contacts, so a project that names one is asked about before anything looks at the path.

use std::path::Path;

/// The other computer a path is on, worked out from its text alone. A drive letter counts as this
/// PC, because a network drive is a connection the user made themselves.
pub fn server(path: &Path) -> Option<String> {
    let text = path.to_string_lossy().replace('/', r"\");
    let device = [r"\\?\", r"\\.\", r"\??\"]
        .iter()
        .find_map(|start| text.strip_prefix(start));
    let Some(device) = device else {
        if let Some(rest) = text.strip_prefix(r"\\") {
            return Some(rest.split('\\').find(|part| !part.is_empty())?.to_owned());
        }
        // What reads media also takes addresses, such as http://, which a path on this PC can't
        // look like because only its drive has a colon.
        let past_drive = match text.get(1..2) {
            Some(":") => &text[2..],
            _ => &text,
        };
        return past_drive
            .contains(':')
            .then(|| path.to_string_lossy().into_owned());
    };
    let parts: Vec<&str> = device.split('\\').filter(|part| !part.is_empty()).collect();
    let first = *parts.first()?;
    let is_drive = matches!(first.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic());
    let is_volume = first
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("Volume{"));
    // Going up from a drive written this way can reach any device, the network's among them.
    if (is_drive || is_volume) && !parts.contains(&"..") {
        return None;
    }
    if first.eq_ignore_ascii_case("UNC")
        && let Some(server) = parts.get(1)
    {
        return Some((*server).to_owned());
    }
    // Windows has other names for the network and for devices, which no ordinary path uses.
    Some(text)
}

/// Whether two names are the same computer, as Windows compares them.
pub fn same_server(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_on_another_computer_names_it_however_it_is_written() {
        for path in [
            r"\\nas\videos\a.mp4",
            "//nas/videos/a.mp4",
            r"\/nas\videos/a.mp4",
            r"\\\nas\videos\a.mp4",
            r"\\?\UNC\nas\videos\a.mp4",
            r"\\?\unc\nas\videos\a.mp4",
            "//?/UNC/nas/videos/a.mp4",
            r"\\.\UNC\nas\videos\a.mp4",
            r"\??\UNC\nas\videos\a.mp4",
        ] {
            assert_eq!(server(Path::new(path)).as_deref(), Some("nas"), "{path}");
        }
        assert_eq!(
            server(Path::new(r"\\nas@SSL@8443\DavWWWRoot\a.mp4")).as_deref(),
            Some("nas@SSL@8443")
        );
    }

    #[test]
    fn device_paths_that_can_reach_the_network_are_not_taken_for_this_pc() {
        for path in [
            r"\\?\GLOBALROOT\Device\Mup\nas\videos\a.mp4",
            r"\\.\Global\UNC\nas\videos\a.mp4",
            r"\\.\C:\..\UNC\nas\videos\a.mp4",
            "//?/C:/../UNC/nas/videos/a.mp4",
        ] {
            assert!(server(Path::new(path)).is_some(), "{path}");
        }
    }

    #[test]
    fn addresses_are_not_taken_for_files_on_this_pc() {
        for path in [
            "http://nas/a.png",
            "file://nas/videos/a.png",
            r"subfile,,start,0,end,0,,:\\nas\videos\a.png",
        ] {
            assert_eq!(server(Path::new(path)).as_deref(), Some(path));
        }
    }

    #[test]
    fn paths_on_this_pc_and_on_mapped_drives_name_no_computer() {
        for path in [
            r"C:\videos\a.mp4",
            r"Z:\videos\a.mp4",
            "C:/videos/a.mp4",
            r"C:\videos\..\a.mp4",
            r"\videos\a.mp4",
            r"videos\a.mp4",
            r"\\?\C:\videos\a.mp4",
            r"\\.\c:\videos\a.mp4",
            r"\\?\Volume{26a21bda-a627-11d7-9931-806e6f6e6963}\a.mp4",
            "",
        ] {
            assert_eq!(server(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn capitals_do_not_make_it_another_computer() {
        assert!(same_server("NAS", "nas"));
        assert!(!same_server("nas", "nas2"));
    }
}
