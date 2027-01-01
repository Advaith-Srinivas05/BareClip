use super::*;
use crate::test_folders::test_folder;

fn folder(name: &str) -> PathBuf {
    let folder = test_folder("bareclip-file-tests").join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn file_in(folder: &Path, name: &str, contents: &[u8]) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

fn date(text: &str) -> DateTime {
    DateTime::parse(text).unwrap()
}

#[test]
fn a_rename_keeps_the_extension_and_refuses_a_name_already_used() {
    let folder = folder("rename");
    let clip = file_in(&folder, "clip.mp4", b"a");
    file_in(&folder, "taken.mp4", b"b");

    let renamed = rename(&clip, "  Holiday 2025 ").unwrap();
    assert_eq!(renamed, folder.join("Holiday 2025.mp4"));
    assert!(renamed.exists() && !clip.exists());

    let clash = rename(&renamed, "taken").unwrap_err();
    assert!(clash.contains("already a file called taken.mp4"), "{clash}");
    assert!(renamed.exists(), "the old name stays");
    assert_eq!(std::fs::read(folder.join("taken.mp4")).unwrap(), b"b");

    let cased = rename(&renamed, "HOLIDAY 2025").unwrap();
    assert_eq!(
        cased.file_name().unwrap(),
        "HOLIDAY 2025.mp4",
        "case alone can change"
    );
}

#[test]
fn the_case_of_an_accented_letter_alone_can_change() {
    let folder = folder("rename-accented");
    let clip = file_in(&folder, "\u{c4}rger.mp4", b"a");

    let cased = rename(&clip, "\u{e4}rger").unwrap();
    let names: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(cased.file_name().unwrap(), "\u{e4}rger.mp4");
    assert_eq!(names, ["\u{e4}rger.mp4"], "the one file has its new name");
    assert_eq!(std::fs::read(&cased).unwrap(), b"a");
}

#[test]
fn names_windows_wont_take_say_why_and_change_nothing() {
    let folder = folder("bad-names");
    let clip = file_in(&folder, "clip.mp4", b"a");
    for (name, says) in [
        ("a:b", ":"),
        ("   ", "at least one"),
        ("", "at least one"),
        ("what?", "?"),
        ("ends.", "end with a dot"),
        ("con", "keeps the name"),
        ("LPT1", "keeps the name"),
    ] {
        let problem = rename(&clip, name).unwrap_err();
        assert!(problem.contains(says), "{name}: {problem}");
        assert!(clip.exists());
    }
    assert_eq!(
        name_problem("con game"),
        None,
        "only the whole name is kept"
    );
}

#[test]
fn created_and_modified_dates_are_set_and_read_back_to_the_second() {
    let folder = folder("dates");
    let clip = file_in(&folder, "clip.mp4", b"a");
    let created = from_local(date("2021-03-04 05:06:07")).unwrap();
    let modified = from_local(date("2022-08-09 10:11:12")).unwrap();

    set_file_times(&clip, Some(created), Some(modified)).unwrap();
    let (read_created, read_modified) = file_times(&clip).unwrap();
    assert_eq!(local_parts(read_created), date("2021-03-04 05:06:07"));
    assert_eq!(local_parts(read_modified), date("2022-08-09 10:11:12"));

    let later = from_local(date("2023-01-01 00:00:00")).unwrap();
    set_file_times(&clip, None, Some(later)).unwrap();
    let (kept, changed) = file_times(&clip).unwrap();
    assert_eq!(
        local_parts(kept),
        date("2021-03-04 05:06:07"),
        "None leaves it"
    );
    assert_eq!(local_parts(changed), date("2023-01-01 00:00:00"));
}

#[test]
fn local_and_utc_times_go_there_and_back() {
    let moment = from_utc(date("2025-09-14 01:35:00")).unwrap();
    assert_eq!(utc_parts(moment), date("2025-09-14 01:35:00"));
    assert_eq!(from_local(local_parts(moment)), Some(moment));
}

#[test]
fn dates_long_before_1970_and_far_ahead_are_kept() {
    let clip = file_in(&folder("old-dates"), "clip.mp4", b"a");
    for typed in [
        "1601-01-03 00:00:00",
        "1901-02-03 04:05:06",
        "1965-06-01 07:08:09",
        "1969-12-31 23:59:59",
        "1970-01-03 00:00:00",
        "2600-01-01 00:00:00",
        "9999-12-30 23:59:59",
    ] {
        let utc = from_utc(date(typed)).unwrap();
        assert_eq!(utc_parts(utc), date(typed), "in UTC");
        let moment = from_local(date(typed)).unwrap();
        assert_eq!(local_parts(moment), date(typed), "on this PC's clock");

        set_file_times(&clip, Some(moment), Some(moment)).unwrap();
        let (created, modified) = file_times(&clip).unwrap();
        assert_eq!(local_parts(created), date(typed), "Created");
        assert_eq!(local_parts(modified), date(typed), "Modified");
    }
}

#[test]
fn a_swapped_in_copy_keeps_the_originals_created_date() {
    let folder = folder("swap");
    let original = file_in(&folder, "clip.mp4", b"old");
    let created = from_local(date("2020-05-05 05:05:05")).unwrap();
    set_file_times(&original, Some(created), None).unwrap();
    let copy = copy_path_for(&original);
    assert_eq!(
        copy.extension().unwrap(),
        "mp4",
        "it is written as the same kind"
    );
    std::fs::write(&copy, b"new").unwrap();

    assert_eq!(swap_in(&original, &copy), Ok(None));
    assert_eq!(names_in(&folder), ["clip.mp4"], "nothing is left beside it");
    assert_eq!(std::fs::read(&original).unwrap(), b"new");
    assert!(!copy.exists());
    let (kept, _) = file_times(&original).unwrap();
    assert_eq!(local_parts(kept), date("2020-05-05 05:05:05"));
}

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// An original and its copy, ready to swap.
fn ready_to_swap(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let folder = folder(name);
    let original = file_in(&folder, "clip.mp4", b"old");
    let copy = copy_path_for(&original);
    std::fs::write(&copy, b"new").unwrap();
    (folder, original, copy)
}

#[test]
fn a_swap_that_fails_keeps_the_original_whatever_state_windows_leaves() {
    use windows_sys::Win32::Foundation::{
        ERROR_UNABLE_TO_MOVE_REPLACEMENT, ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
        ERROR_UNABLE_TO_REMOVE_REPLACED,
    };
    for code in [
        ERROR_UNABLE_TO_REMOVE_REPLACED,
        ERROR_UNABLE_TO_MOVE_REPLACEMENT,
        ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
    ] {
        let (folder, original, copy) = ready_to_swap(&format!("swap-{code}"));
        let problem = swap_in_with(&original, &copy, |original, _, old| {
            // Only the last one leaves the original under its other name.
            if code == ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 {
                std::fs::rename(original, old).unwrap();
            }
            Err(code)
        })
        .unwrap_err();
        assert!(
            problem.starts_with("The changed copy couldn't take the file's place."),
            "{problem}"
        );
        assert_eq!(names_in(&folder), ["clip.mp4"], "error {code}");
        assert_eq!(std::fs::read(&original).unwrap(), b"old", "error {code}");
    }
}

#[test]
fn an_original_that_cant_be_put_back_is_kept_with_the_copy_and_both_are_named() {
    use std::os::windows::fs::OpenOptionsExt;
    let (folder, original, copy) = ready_to_swap("swap-stuck");
    let old = beside(&original, "old", 1);
    let holding = std::cell::RefCell::new(None);
    let problem = swap_in_with(&original, &copy, |original, _, old| {
        std::fs::rename(original, old).unwrap();
        // Another program reading it, which keeps it from being moved back.
        let reader = std::fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(old);
        *holding.borrow_mut() = Some(reader.unwrap());
        Err(1177)
    })
    .unwrap_err();
    assert_eq!(std::fs::read(&old).unwrap(), b"old");
    assert_eq!(std::fs::read(&copy).unwrap(), b"new");
    assert_eq!(names_in(&folder).len(), 2);
    for path in [&old, &copy] {
        assert!(problem.contains(&*path.to_string_lossy()), "{problem}");
    }
}

#[test]
fn the_copy_is_kept_when_the_original_is_nowhere() {
    let (_, original, copy) = ready_to_swap("swap-gone");
    let problem = swap_in_with(&original, &copy, |original, _, _| {
        std::fs::remove_file(original).unwrap();
        Err(1176)
    })
    .unwrap_err();
    assert_eq!(std::fs::read(&copy).unwrap(), b"new");
    assert!(problem.contains(&*copy.to_string_lossy()), "{problem}");
}

#[test]
fn a_file_another_program_holds_stays_as_it_was() {
    use std::os::windows::fs::OpenOptionsExt;
    let (folder, original, copy) = ready_to_swap("swap-held");
    let reader = std::fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&original)
        .unwrap();
    assert!(swap_in(&original, &copy).is_err());
    assert_eq!(names_in(&folder), ["clip.mp4"]);
    assert_eq!(std::fs::read(&original).unwrap(), b"old");
    drop(reader);
}

#[test]
fn a_file_left_by_an_earlier_failed_swap_is_not_overwritten() {
    let (folder, original, copy) = ready_to_swap("swap-again");
    let earlier = beside(&original, "old", 1);
    std::fs::write(&earlier, b"the only one").unwrap();
    assert_eq!(swap_in(&original, &copy), Ok(None));
    assert_eq!(std::fs::read(&original).unwrap(), b"new");
    assert_eq!(std::fs::read(&earlier).unwrap(), b"the only one");
    assert_eq!(names_in(&folder).len(), 2, "and nothing new is left");
}

#[test]
fn a_copy_left_by_an_earlier_failed_swap_is_not_written_over() {
    let (folder, original, left) = ready_to_swap("copy-again");
    let copy = copy_path_for(&original);
    assert_ne!(copy, left);
    std::fs::write(&copy, b"newer").unwrap();
    assert_eq!(swap_in(&original, &copy), Ok(None));
    assert_eq!(std::fs::read(&original).unwrap(), b"newer");
    assert_eq!(std::fs::read(&left).unwrap(), b"new");
    assert_eq!(names_in(&folder).len(), 2, "and nothing else is left");
}

#[test]
fn an_original_that_cant_be_removed_after_the_swap_is_named() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_, original, copy) = ready_to_swap("swap-stray");
    let holding = std::cell::RefCell::new(None);
    let left = swap_in_with(&original, &copy, |original, copy, old| {
        std::fs::rename(original, old).unwrap();
        std::fs::rename(copy, original).unwrap();
        let reader = std::fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(old);
        *holding.borrow_mut() = Some(reader.unwrap());
        Ok(())
    });
    assert_eq!(left, Ok(Some(beside(&original, "old", 1))));
    assert_eq!(std::fs::read(&original).unwrap(), b"new");
}

#[test]
fn free_space_is_known_for_a_real_drive() {
    assert!(free_space(&std::env::temp_dir()).is_some_and(|free| free > 0));
}

/// The path with every folder in its long form, as the Recycle Bin records it, so a short
/// 8.3 name such as `RUNNER~1` in the temp folder still matches. The file itself may be gone.
fn long_form(path: &Path) -> PathBuf {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return path.to_owned();
    };
    let Ok(parent) = std::fs::canonicalize(parent) else {
        return path.to_owned();
    };
    let parent = parent.to_string_lossy();
    PathBuf::from(parent.strip_prefix(r"\\?\").unwrap_or(&parent)).join(name)
}

#[test]
fn long_form_spells_out_short_folder_names() {
    let folder = folder("long form");
    let inside = folder.join("a folder with a long name");
    std::fs::create_dir_all(&inside).unwrap();
    let short = short_name(&inside);
    let file = short.join("clip.mp4");
    assert_eq!(long_form(&file), long_form(&inside.join("clip.mp4")));
    assert_eq!(
        long_form(&file).parent().unwrap().file_name().unwrap(),
        "a folder with a long name"
    );
}

/// The folder's 8.3 short name, or the folder itself where the drive keeps none.
fn short_name(folder: &Path) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut buffer = vec![0u16; 1024];
    // SAFETY: both buffers live until the call returns, and the length given is the buffer's.
    let length = unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), 1024) } as usize;
    if length == 0 || length > buffer.len() {
        return folder.to_owned();
    }
    PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length]))
}

/// Where the Recycle Bin keeps a file deleted from this path: its record and the file itself.
fn find_in_recycle_bin(original: &Path) -> Option<(PathBuf, PathBuf)> {
    let original = &long_form(original);
    let drive = original.components().next()?;
    let bin = PathBuf::from(format!(
        "{}\\$Recycle.Bin",
        drive.as_os_str().to_string_lossy()
    ));
    for user in std::fs::read_dir(bin).ok()?.filter_map(Result::ok) {
        let Ok(entries) = std::fs::read_dir(user.path()) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("$I") else {
                continue;
            };
            let Ok(record) = std::fs::read(entry.path()) else {
                continue;
            };
            // Version 2 records keep the name's length at 24 and the name from 28.
            let units: Vec<u16> = record
                .get(28..)
                .unwrap_or_default()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .take_while(|unit| *unit != 0)
                .collect();
            let path = String::from_utf16_lossy(&units);
            if path.eq_ignore_ascii_case(&original.to_string_lossy()) {
                return Some((entry.path(), user.path().join(format!("$R{rest}"))));
            }
        }
    }
    None
}

#[test]
fn a_deleted_file_goes_to_the_recycle_bin_and_can_come_back() {
    let folder = folder("recycle with a long name");
    // Through the folder's short name, as GitHub's temp folder is, which the Recycle Bin records
    // in its long form.
    let clip = file_in(&short_name(&folder), "deleted clip.mp4", b"keep me");

    move_to_recycle_bin(&clip).unwrap();
    assert!(!clip.exists());
    let (record, kept) = find_in_recycle_bin(&clip).expect("it is in the Recycle Bin");
    assert_eq!(std::fs::read(&kept).unwrap(), b"keep me", "nothing is lost");

    // Put it back, so the test leaves nothing in the Recycle Bin.
    std::fs::rename(&kept, &clip).unwrap();
    std::fs::remove_file(record).unwrap();
    assert_eq!(std::fs::read(&clip).unwrap(), b"keep me");
    assert!(move_to_recycle_bin(&folder.join("gone.mp4")).is_err());
}

/// The same file through this PC's own network share for its drive, where Windows keeps no
/// Recycle Bin. `None` where the share can't be reached.
fn over_the_network(path: &Path) -> Option<PathBuf> {
    let path = long_form(path).to_string_lossy().into_owned();
    let (drive, rest) = path.split_once(':')?;
    let shared = PathBuf::from(format!(r"\\localhost\{drive}${rest}"));
    shared.exists().then_some(shared)
}

#[test]
fn a_file_windows_cant_recycle_is_kept() {
    let folder = folder("no recycle bin");
    let clip = file_in(&folder, "only copy.mp4", b"keep me");
    let Some(shared) = over_the_network(&clip) else {
        eprintln!("not checked: this PC's own share can't be reached");
        return;
    };

    let result = move_to_recycle_bin(&shared);
    assert!(clip.exists(), "the only copy was destroyed: {result:?}");
    assert_eq!(std::fs::read(&clip).unwrap(), b"keep me");
    assert!(result.unwrap_err().contains("no Recycle Bin"));

    // Windows' own delete refuses too, for a drive whose settings don't show it has no bin.
    let result = recycle::recycle(&shared);
    assert_eq!(std::fs::read(&clip).unwrap(), b"keep me");
    assert!(result.unwrap_err().contains("no Recycle Bin"));
}

#[test]
fn a_file_still_in_use_is_kept_and_says_so() {
    use std::os::windows::fs::OpenOptionsExt;
    let clip = file_in(&folder("in use"), "playing.mp4", b"keep me");
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&clip)
        .unwrap();
    assert_eq!(
        move_to_recycle_bin(&clip),
        Err("It is still in use.".to_owned())
    );
    drop(reader);
    assert_eq!(std::fs::read(&clip).unwrap(), b"keep me");
}

#[test]
fn the_default_apps_link_names_bareclips_own_page() {
    let link = default_apps_link();
    assert!(
        link.starts_with("ms-settings:defaultapps?registeredApp"),
        "{link}"
    );
    assert!(link.ends_with("=BareClip"));
}

#[test]
fn bareclip_is_the_default_player_only_when_every_type_opens_in_it() {
    let all_bareclip = |extension: &str| {
        let kind = if crate::text::PLAYER_VIDEO_EXTENSIONS.contains(&extension) {
            "BareClip.Video"
        } else {
            "BareClip.Audio"
        };
        Some(kind.to_owned())
    };
    assert!(!every_type_opens_in_bareclip(|_| None), "nothing set");
    assert!(every_type_opens_in_bareclip(all_bareclip));
    assert!(
        every_type_opens_in_bareclip(|extension| if extension == "mkv" {
            Some(r"Applications\BareClip.exe".to_owned())
        } else {
            all_bareclip(extension)
        }),
        "bareclip.exe picked by browsing still counts"
    );
    for (other, opener) in [("mp4", Some("WMP11.AssocFile.MP4")), ("opus", None)] {
        assert!(
            !every_type_opens_in_bareclip(|extension| if extension == other {
                opener.map(str::to_owned)
            } else {
                all_bareclip(extension)
            }),
            "one type opening elsewhere is enough: .{other}"
        );
    }
}

#[test]
fn windows_says_what_opens_a_type() {
    // Every Windows opens a text file with something, and calls a made-up type Unknown.
    let text = opens_with("txt").expect("text files open with something");
    assert!(!text.is_empty() && text != "Unknown", "{text}");
    let made_up = opens_with("bareclip-made-up-type");
    assert!(
        made_up.as_deref().is_none_or(|opener| opener == "Unknown"),
        "{made_up:?}"
    );
}

#[test]
fn explorer_is_given_a_files_whole_name_whatever_is_in_it() {
    use std::os::windows::ffi::OsStringExt;

    assert_eq!(
        select_in_explorer(Path::new(r"D:\clips\a, b,c.mp4")),
        r#"/select,"D:\clips\a, b,c.mp4""#,
        "a comma outside quotes would end the name"
    );

    // Half an emoji, as a name cut at a fixed length can end in.
    let mut broken: Vec<u16> = r"D:\clips\a".encode_utf16().collect();
    broken.push(0xD83D);
    let sent: Vec<u16> = select_in_explorer(Path::new(&OsString::from_wide(&broken)))
        .encode_wide()
        .collect();
    let mut wanted: Vec<u16> = r#"/select,""#.encode_utf16().collect();
    wanted.extend(&broken);
    wanted.push(u16::from(b'"'));
    assert_eq!(sent, wanted, "the broken character goes as it is");
}
