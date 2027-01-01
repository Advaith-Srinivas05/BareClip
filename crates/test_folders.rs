//! The folders tests keep their files in, inside the temporary one. Each crate whose tests need it
//! includes this file by its path, only when testing, so none of it ships.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

/// Longer than any run takes, so what is older belongs to none still going.
const LONGEST_RUN: Duration = Duration::from_secs(24 * 60 * 60);

/// A folder tests share, made if it isn't there. The first time a run asks for it, what earlier
/// runs left in it is cleared. Whatever is put in it has the process's number in its name.
pub fn test_folder(name: &str) -> PathBuf {
    static CLEARED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder).expect("the folder can be created");
    let mut cleared = CLEARED.lock().unwrap_or_else(PoisonError::into_inner);
    if cleared.insert(name.to_owned()) {
        clear_older_than(SystemTime::now() - LONGEST_RUN, &folder);
    }
    folder
}

/// Removes what tests left in a folder and nothing has touched since `limit`.
pub fn clear_older_than(limit: SystemTime, folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let has_number = name
            .to_string_lossy()
            .contains(|c: char| c.is_ascii_digit());
        let path = entry.path();
        if !has_number || !last_touched(&path).is_ok_and(|touched| touched < limit) {
            continue;
        }
        let removed = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match removed {
            // Another run starting now clears the same folder.
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                eprintln!("{} could not be cleared: {error}", path.display());
            }
            _ => {}
        }
    }
}

/// When a file, or anything in a folder, was last written or made. A copy keeps the date its
/// original was written, so that alone would make a new one look old.
fn last_touched(path: &Path) -> io::Result<SystemTime> {
    let data = std::fs::symlink_metadata(path)?;
    if data.is_symlink() {
        return Err(io::Error::other(
            "a link leads to files that aren't a test's",
        ));
    }
    let mut touched = data.modified()?.max(data.created()?);
    if data.is_dir() {
        for entry in std::fs::read_dir(path)? {
            touched = touched.max(last_touched(&entry?.path())?);
        }
    }
    Ok(touched)
}
