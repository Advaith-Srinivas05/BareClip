//! Clearing what earlier test runs left behind, tried on a made-up folder.

#[path = "../../test_folders.rs"]
mod test_folders;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, SystemTime},
};

use test_folders::{clear_older_than, test_folder};

fn write(path: PathBuf) {
    fs::create_dir_all(path.parent().expect("it is in a folder")).expect("the folder is made");
    fs::write(path, "x").expect("it can be written");
}

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .expect("it can be listed")
        .map(|entry| {
            let name = entry.expect("it can be listed").file_name();
            name.to_string_lossy().into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn only_what_an_earlier_run_left_is_cleared() {
    let scratch = test_folder("bareclip-core-tests").join(format!("clear-{}", std::process::id()));
    let shared = scratch.join("shared");
    let elsewhere = scratch.join("elsewhere");
    write(elsewhere.join("precious.mp4"));
    write(shared.join("clip-101.mp4"));
    write(shared.join("project-101/recovery/1.recovery"));
    write(shared.join("still-going-102/recovery/1.recovery"));
    write(shared.join("somebodys-notes.txt"));
    let linked = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(shared.join("link-101"))
        .arg(&elsewhere)
        .output()
        .expect("the link can be made");
    assert!(linked.status.success());
    thread::sleep(Duration::from_millis(50));
    let limit = SystemTime::now();
    thread::sleep(Duration::from_millis(50));
    // Deep inside, so the folder's own date doesn't change.
    write(shared.join("still-going-102/recovery/2.recovery"));
    // A copy has the date its original was written.
    fs::copy(shared.join("clip-101.mp4"), shared.join("copied-103.mp4")).expect("it can be copied");
    write(shared.join("clip-103.mp4"));

    clear_older_than(limit, &shared);

    assert_eq!(
        names_in(&shared),
        [
            "clip-103.mp4",
            "copied-103.mp4",
            "link-101",
            "somebodys-notes.txt",
            "still-going-102"
        ]
    );
    assert_eq!(names_in(&shared.join("still-going-102/recovery")).len(), 2);
    assert_eq!(names_in(&elsewhere), ["precious.mp4"]);
    fs::remove_dir(shared.join("link-101")).expect("the link can be removed");
    fs::remove_dir_all(&scratch).expect("nothing holds on to it");
}

#[test]
fn a_folder_that_isnt_there_is_nothing_to_clear() {
    let missing = std::env::temp_dir().join("bareclip-no-such-folder");
    clear_older_than(SystemTime::now(), &missing);
}
