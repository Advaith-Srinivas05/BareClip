//! Changes to files on disk: renaming, the Recycle Bin, Windows' Created and Modified dates, and
//! swapping a rewritten copy in for the original.

use std::{
    ffi::{OsStr, OsString},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS,
        ERROR_SHARING_VIOLATION, FILETIME, GetLastError, INVALID_HANDLE_VALUE, SYSTEMTIME,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, GetDiskFreeSpaceExW, MoveFileExW, OPEN_EXISTING,
        REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW, SetFileTime,
    },
    System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
        TzSpecificLocalTimeToSystemTime,
    },
};

use crate::components::DateTime;

mod recycle;

/// How long a change waits for readers that are still letting go of the file.
const WAIT_FOR_READERS: Duration = Duration::from_secs(2);
/// Names Windows keeps for devices, which no file can have, with or without an extension.
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Text as Windows takes it: UTF-16, ended with a zero.
pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Why Windows won't take a name, in plain words, or `None` if it will.
pub fn name_problem(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("A name needs at least one letter or number.".to_owned());
    }
    if let Some(bad) = name
        .chars()
        .find(|c| r#"<>:"/\|?*"#.contains(*c) || c.is_control())
    {
        let shown = if bad.is_control() {
            "an invisible character".to_owned()
        } else {
            bad.to_string()
        };
        return Some(format!(
            "Windows doesn't allow {shown} in a name. Leave out < > : \" / \\ | ? *"
        ));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Some("Windows doesn't allow a name to end with a dot or a space.".to_owned());
    }
    let stem = name.split('.').next().unwrap_or(name).trim();
    if RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        return Some(format!("Windows keeps the name {stem} for itself."));
    }
    None
}

/// Runs a change, trying again while another reader is still letting go of the file.
fn retrying<T>(mut change: impl FnMut() -> Result<T, u32>) -> Result<T, u32> {
    let started = Instant::now();
    loop {
        match change() {
            Err(code)
                if matches!(code, ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)
                    && started.elapsed() < WAIT_FOR_READERS =>
            {
                thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// Renames a file in its own folder, keeping its extension, without replacing anything.
/// Gives the new path.
pub fn rename(path: &Path, new_stem: &str) -> Result<PathBuf, String> {
    let new_stem = new_stem.trim();
    if let Some(problem) = name_problem(new_stem) {
        return Err(problem);
    }
    let name = match path.extension() {
        Some(extension) => format!("{new_stem}.{}", extension.to_string_lossy()),
        None => new_stem.to_owned(),
    };
    let target = path.with_file_name(&name);
    if target == path {
        return Ok(target);
    }
    // Only the case differs, which Windows sees as the same file, so it is renamed in place. Any
    // letter counts, not only A to Z. Should Windows still see two files, the move below refuses
    // to replace the other one.
    let same_file =
        target.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
    if !same_file && target.exists() {
        return Err(format!("There's already a file called {name} here."));
    }
    let (from, to) = (wide(path), wide(&target));
    // SAFETY: both names are nul-terminated and live until the call returns.
    let moved = retrying(|| {
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
            Ok(())
        } else {
            Err(unsafe { GetLastError() })
        }
    });
    match moved {
        Ok(()) => Ok(target),
        Err(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) => {
            Err(format!("There's already a file called {name} here."))
        }
        Err(code) => Err(format!(
            "Windows wouldn't rename it. {}",
            std::io::Error::from_raw_os_error(code as i32)
        )),
    }
}

/// Moves a file to the Recycle Bin, quietly, so it can be brought back from there. A file Windows
/// can't keep there, such as one on a network drive, is left alone and the reason given.
pub fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
    let absolute = std::path::absolute(path).map_err(|error| error.to_string())?;
    let Ok(details) = std::fs::metadata(&absolute) else {
        return Err("The file isn't there any more.".to_owned());
    };
    recycle::check(&absolute, details.len())?;
    recycle::recycle(&absolute)?;
    if absolute.exists() {
        return Err("It is still in use.".to_owned());
    }
    Ok(())
}

/// File times count tenths of a microsecond from 1601, which is this long before 1970.
const FROM_1601: Duration = Duration::from_secs(11_644_473_600);

fn to_file_time(time: SystemTime) -> FILETIME {
    let since_1601 = match time.duration_since(UNIX_EPOCH) {
        Ok(since_1970) => FROM_1601 + since_1970,
        Err(before_1970) => FROM_1601.saturating_sub(before_1970.duration()),
    };
    let ticks = (since_1601.as_nanos() / 100) as u64;
    FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    }
}

fn from_file_time(time: FILETIME) -> SystemTime {
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    // In two parts, because counting every nanosecond runs out in the year 2554.
    UNIX_EPOCH - FROM_1601
        + Duration::from_secs(ticks / 10_000_000)
        + Duration::from_nanos(ticks % 10_000_000 * 100)
}

fn to_parts(time: SYSTEMTIME) -> DateTime {
    DateTime {
        year: time.wYear,
        month: time.wMonth as u8,
        day: time.wDay as u8,
        hour: time.wHour as u8,
        minute: time.wMinute as u8,
        second: time.wSecond as u8,
    }
}

fn from_parts(parts: DateTime) -> SYSTEMTIME {
    SYSTEMTIME {
        wYear: parts.year,
        wMonth: u16::from(parts.month),
        wDayOfWeek: 0,
        wDay: u16::from(parts.day),
        wHour: u16::from(parts.hour),
        wMinute: u16::from(parts.minute),
        wSecond: u16::from(parts.second),
        wMilliseconds: 0,
    }
}

/// A moment as the date and time in UTC, to the second.
pub fn utc_parts(time: SystemTime) -> DateTime {
    let file_time = to_file_time(time);
    let mut utc = SYSTEMTIME::default();
    // SAFETY: both are locals that live until the call returns.
    unsafe { FileTimeToSystemTime(&file_time, &mut utc) };
    to_parts(utc)
}

/// The moment a UTC date and time names.
pub fn from_utc(parts: DateTime) -> Option<SystemTime> {
    let utc = from_parts(parts);
    let mut file_time = FILETIME::default();
    // SAFETY: both are locals that live until the call returns.
    (unsafe { SystemTimeToFileTime(&utc, &mut file_time) } != 0).then(|| from_file_time(file_time))
}

/// A moment as the date and time on this PC's clock, to the second.
pub fn local_parts(time: SystemTime) -> DateTime {
    let utc = from_parts(utc_parts(time));
    let mut local = SYSTEMTIME::default();
    // SAFETY: a null time zone means this PC's, and both are locals.
    if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) } == 0 {
        // The first hours of 1601, which are before Windows' first moment west of Greenwich.
        return to_parts(utc);
    }
    to_parts(local)
}

/// The moment a date and time on this PC's clock names.
pub fn from_local(parts: DateTime) -> Option<SystemTime> {
    let local = from_parts(parts);
    let mut utc = SYSTEMTIME::default();
    // SAFETY: a null time zone means this PC's, and both are locals.
    if unsafe { TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut utc) } == 0 {
        return None;
    }
    from_utc(to_parts(utc))
}

/// When Windows says a file was created and last changed.
pub fn file_times(path: &Path) -> std::io::Result<(SystemTime, SystemTime)> {
    let metadata = std::fs::metadata(path)?;
    Ok((metadata.created()?, metadata.modified()?))
}

/// Sets Windows' Created and Modified dates. `None` leaves one as it is.
pub fn set_file_times(
    path: &Path,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
) -> std::io::Result<()> {
    let name = wide(path);
    let opened = retrying(|| {
        // SAFETY: the name is nul-terminated and lives until the call returns.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_WRITE_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(unsafe { GetLastError() })
        } else {
            Ok(handle)
        }
    })
    .map_err(|code| std::io::Error::from_raw_os_error(code as i32))?;
    let created = created.map(to_file_time);
    let modified = modified.map(to_file_time);
    let pointer = |time: &Option<FILETIME>| {
        time.as_ref()
            .map_or(std::ptr::null(), |time| time as *const FILETIME)
    };
    // SAFETY: the handle is open, and each time is null or a local that outlives the call.
    let set = unsafe {
        SetFileTime(
            opened,
            pointer(&created),
            std::ptr::null(),
            pointer(&modified),
        )
    };
    let error = (set == 0).then(std::io::Error::last_os_error);
    unsafe { CloseHandle(opened) };
    error.map_or(Ok(()), Err)
}

/// Puts a rewritten copy in place of the original. Windows keeps the original's Created date
/// and other details, and the copy's name is gone afterwards. If it can't, the original stays
/// and the copy goes, or the problem says where both are. Gives where the original is if it
/// couldn't be removed afterwards.
pub fn swap_in(original: &Path, copy: &Path) -> Result<Option<PathBuf>, String> {
    swap_in_with(original, copy, |original, copy, old| {
        let (original, copy, old) = (wide(original), wide(copy), wide(old));
        // SAFETY: the names are nul-terminated and live until the call returns.
        let swapped = unsafe {
            ReplaceFileW(
                original.as_ptr(),
                copy.as_ptr(),
                old.as_ptr(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if swapped != 0 {
            Ok(())
        } else {
            Err(unsafe { GetLastError() })
        }
    })
}

fn is_there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// `replace` puts the second file in place of the first, which it moves to the third name, or
/// gives Windows' error.
fn swap_in_with(
    original: &Path,
    copy: &Path,
    replace: impl Fn(&Path, &Path, &Path) -> Result<(), u32>,
) -> Result<Option<PathBuf>, String> {
    // Without a name for the original to wait under, Windows can fail with it already gone.
    let old = unused_beside(original, "old");
    // The copy has to be on the drive itself before the original goes.
    let swapped = std::fs::File::options()
        .write(true)
        .open(copy)
        .and_then(|copy| copy.sync_all())
        .and_then(|()| {
            retrying(|| replace(original, copy, &old))
                .map_err(|code| std::io::Error::from_raw_os_error(code as i32))
        });
    let Err(error) = swapped else {
        let removed = retrying(|| {
            std::fs::remove_file(&old)
                .map_err(|error| error.raw_os_error().unwrap_or_default() as u32)
        });
        return Ok((removed.is_err() && is_there(&old)).then_some(old));
    };
    if !is_there(original) && is_there(&old) {
        let (from, to) = (wide(&old), wide(original));
        // SAFETY: both names are nul-terminated and live until the call returns.
        let _ = retrying(
            || match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } {
                0 => Err(unsafe { GetLastError() }),
                _ => Ok(()),
            },
        );
    }
    if is_there(original) {
        let _ = std::fs::remove_file(copy);
        return Err(format!(
            "The changed copy couldn't take the file's place. {error}"
        ));
    }
    let kept = if is_there(&old) {
        format!("The file is now {}, and the", old.display())
    } else {
        "The file isn't in its place any more. The".to_owned()
    };
    Err(format!(
        "Windows stopped partway through the change. {kept} changed copy is {}. {error}",
        copy.display()
    ))
}

/// How much room is free on the drive holding a folder.
pub fn free_space(folder: &Path) -> Option<u64> {
    let name = wide(folder);
    let mut free = 0_u64;
    // SAFETY: the name is nul-terminated, and the count is a local.
    (unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } != 0)
        .then_some(free)
}

/// The page of Windows' Default apps for BareClip, where one press makes it the player for
/// every type. It is listed for everyone when installed for everyone, and otherwise for the
/// person who installed it.
pub fn default_apps_link() -> &'static str {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let (key, name) = (wide(r"Software\RegisteredApplications"), wide("BareClip"));
    let mut size = 0_u32;
    // SAFETY: the names are nul-terminated, and asking for the size only reads no data.
    let for_everyone = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    } == 0;
    if for_everyone {
        "ms-settings:defaultapps?registeredAppMachine=BareClip"
    } else {
        "ms-settings:defaultapps?registeredAppUser=BareClip"
    }
}

/// The kind Windows opens a file type with, such as `BareClip.Video` for `mp4`, following the
/// user's own choice in Default apps or Open with.
pub fn opens_with(extension: &str) -> Option<String> {
    use windows_sys::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_PROGID, AssocQueryStringW};
    let extension: Vec<u16> = format!(".{extension}").encode_utf16().chain([0]).collect();
    let mut buffer = [0_u16; 260];
    let mut length = buffer.len() as u32;
    // SAFETY: the extension is nul-terminated, and the length is the buffer's, in characters.
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_PROGID,
            extension.as_ptr(),
            std::ptr::null(),
            buffer.as_mut_ptr(),
            &mut length,
        )
    };
    if result != 0 {
        return None;
    }
    let end = buffer.iter().position(|&unit| unit == 0)?;
    Some(String::from_utf16_lossy(&buffer[..end]))
}

/// Whether every type the player plays opens in BareClip, which is what Windows' Set default
/// does on BareClip's Default apps page. One type opening elsewhere is enough to say no.
pub fn is_default_player() -> bool {
    every_type_opens_in_bareclip(opens_with)
}

fn every_type_opens_in_bareclip(opens_with: impl Fn(&str) -> Option<String>) -> bool {
    let mut types = crate::text::PLAYER_VIDEO_EXTENSIONS
        .iter()
        .chain(&crate::text::AUDIO_EXTENSIONS);
    types.all(|extension| {
        opens_with(extension).is_some_and(|opener| {
            // Picking bareclip.exe by browsing for it in Open with names the program instead.
            [
                "BareClip.Video",
                "BareClip.Audio",
                r"Applications\bareclip.exe",
            ]
            .iter()
            .any(|bareclip| opener.eq_ignore_ascii_case(bareclip))
        })
    })
}

/// Opens Windows' Default apps page at BareClip.
pub fn open_default_apps() {
    let _ = std::process::Command::new("explorer.exe")
        .arg(default_apps_link())
        .spawn();
}

/// Opens File Explorer with a file selected.
pub fn show_in_folder(path: &Path) {
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(select_in_explorer(path))
        .spawn();
}

/// What File Explorer is told, to select a file. The path is in quotes, because Explorer takes a
/// comma outside them as the end of it, and is never turned into text, which would lose a
/// character Windows allows in a name but text doesn't.
fn select_in_explorer(path: &Path) -> OsString {
    let mut told = OsString::from("/select,\"");
    told.push(path);
    told.push("\"");
    told
}

/// Where a rewritten copy of a file goes while it is made: beside it, so swapping it in is
/// instant, with its own kind's extension so it is written the same way.
pub fn copy_path_for(path: &Path) -> PathBuf {
    unused_beside(path, "copy")
}

/// A name beside a file that nothing has. A file from an earlier failure may be the only one
/// left, so its name isn't used again.
fn unused_beside(path: &Path, what: &str) -> PathBuf {
    (1..)
        .map(|count| beside(path, what, count))
        .find(|name| !is_there(name))
        .unwrap_or_default()
}

fn beside(path: &Path, what: &str, count: u32) -> PathBuf {
    let mut name = OsString::from("~");
    name.push(path.file_stem().unwrap_or_default());
    name.push(match count {
        1 => format!(".bareclip-{what}"),
        _ => format!(".bareclip-{what}-{count}"),
    });
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

#[cfg(test)]
mod tests;
