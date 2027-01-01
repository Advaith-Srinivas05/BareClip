//! What the app keeps between runs: its settings, and recovery copies of unsaved work.

use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub use crate::hotkeys::Shortcut;
pub use crate::window_place::WindowPlace;
use bareclip_core::{
    project::{CURRENT_VERSION, ProjectError, ProjectFile, TEMPORARY_EXTENSION, write_atomic},
    splice::CutMode,
};
use bareclip_render::GpuId;
use eframe::egui::ThemePreference;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const SETTINGS_FILE: &str = "settings.json";
const RECOVERY_FOLDER: &str = "recovery";
const RECOVERY_EXTENSION: &str = "recovery";
const LOCK_EXTENSION: &str = "lock";
const RECORDING_FOLDER: &str = "recording";
const RECORDING_EXTENSION: &str = "recording";

/// Names the folder the app's own is in, which Windows sets.
pub const APP_FOLDER_VARIABLE: &str = "LOCALAPPDATA";

/// Where the app keeps its files, or `None` if Windows doesn't say.
pub fn app_folder() -> Option<PathBuf> {
    std::env::var_os(APP_FOLDER_VARIABLE).map(|folder| PathBuf::from(folder).join("BareClip"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSetting {
    System,
    Light,
    Dark,
}

impl From<ThemeSetting> for ThemePreference {
    fn from(theme: ThemeSetting) -> Self {
        match theme {
            ThemeSetting::System => Self::System,
            ThemeSetting::Light => Self::Light,
            ThemeSetting::Dark => Self::Dark,
        }
    }
}

impl From<ThemePreference> for ThemeSetting {
    fn from(theme: ThemePreference) -> Self {
        match theme {
            ThemePreference::System => Self::System,
            ThemePreference::Light => Self::Light,
            ThemePreference::Dark => Self::Dark,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportCuts {
    FrameExact,
    Fastest,
}

impl From<ExportCuts> for CutMode {
    fn from(cuts: ExportCuts) -> Self {
        match cuts {
            ExportCuts::FrameExact => Self::FrameExact,
            ExportCuts::Fastest => Self::Keyframe,
        }
    }
}

/// A graphics chip picked in Settings, by its maker's numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuChoice {
    pub vendor: u32,
    pub device: u32,
}

impl From<GpuChoice> for GpuId {
    fn from(chip: GpuChoice) -> Self {
        Self {
            vendor: chip.vendor,
            device: chip.device,
        }
    }
}

impl From<GpuId> for GpuChoice {
    fn from(chip: GpuId) -> Self {
        Self {
            vendor: chip.vendor,
            device: chip.device,
        }
    }
}

/// How much detail a recording keeps, named as in the export window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingQuality {
    MatchSource,
    #[default]
    Balanced,
    Smaller,
}

impl RecordingQuality {
    pub const ALL: [Self; 3] = [Self::MatchSource, Self::Balanced, Self::Smaller];
}

impl From<RecordingQuality> for bareclip_media::Quality {
    fn from(quality: RecordingQuality) -> Self {
        match quality {
            RecordingQuality::MatchSource => Self::MatchSource,
            RecordingQuality::Balanced => Self::Balanced,
            RecordingQuality::Smaller => Self::Smaller,
        }
    }
}

/// How large a screen recording is: the size of what is recorded, or smaller, named by its
/// shorter side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingSize {
    #[default]
    Full,
    P1080,
    P720,
    P480,
}

impl RecordingSize {
    pub const ALL: [Self; 4] = [Self::Full, Self::P1080, Self::P720, Self::P480];

    /// The shorter side it shrinks to, or `None` for the full size.
    pub fn shorter_side(self) -> Option<u32> {
        match self {
            Self::Full => None,
            Self::P1080 => Some(1080),
            Self::P720 => Some(720),
            Self::P480 => Some(480),
        }
    }

    /// Whether it makes something of this size smaller. The full size always fits.
    pub fn fits(self, source: (u32, u32)) -> bool {
        self.shorter_side()
            .is_none_or(|shorter| shorter < source.0.min(source.1))
    }

    /// What it means for something of this size: the size to record at, keeping its shape, or
    /// `None` for its own size, which is also what a size too large for it gives.
    pub fn video_size(self, source: (u32, u32)) -> Option<(u32, u32)> {
        let shorter = self.shorter_side()?;
        self.fits(source)
            .then(|| bareclip_export::size_with_shorter_side(source, shorter))
    }

    /// What it means for something of this size, falling back to the full size where it's too
    /// large, as a menu shows it.
    pub fn for_source(self, source: (u32, u32)) -> Self {
        if self.fits(source) { self } else { Self::Full }
    }
}

/// A camera's size and frame rate, as picked in the camera's recording bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraModeChoice {
    pub width: u32,
    pub height: u32,
    /// Frames per second as a fraction, as the camera gives it.
    pub rate: (u32, u32),
}

impl From<CameraModeChoice> for bareclip_capture::CameraMode {
    fn from(mode: CameraModeChoice) -> Self {
        Self {
            width: mode.width,
            height: mode.height,
            rate: mode.rate,
        }
    }
}

impl From<bareclip_capture::CameraMode> for CameraModeChoice {
    fn from(mode: bareclip_capture::CameraMode) -> Self {
        Self {
            width: mode.width,
            height: mode.height,
            rate: mode.rate,
        }
    }
}

/// How far, in seconds, the player's jumps can be set to go.
pub const JUMP_CHOICES: [u32; 5] = [5, 10, 15, 20, 30];
/// How far each jump goes until it is set.
const DEFAULT_JUMP: u32 = 5;

/// The jump choice nearest to `seconds`, the shorter of two as near.
pub fn nearest_jump(seconds: u32) -> u32 {
    JUMP_CHOICES
        .into_iter()
        .min_by_key(|choice| choice.abs_diff(seconds))
        .unwrap_or(DEFAULT_JUMP)
}

/// The player's choices.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredViewer")]
pub struct ViewerSettings {
    /// Where the player was when it last closed, apart from the editor's window.
    pub window: Option<WindowPlace>,
    /// Where mini view was last left.
    pub mini_window: Option<WindowPlace>,
    /// How loud the player plays, out of 100.
    pub volume: u32,
    pub muted: bool,
    /// How far Jump back and Left go, and Jump forward and Right, in seconds: one of
    /// [`JUMP_CHOICES`].
    pub jump_back: u32,
    pub jump_forward: u32,
}

/// The player's choices as a file has them. Before the two jumps were set apart, one
/// `seek_seconds` of 1 to 60 set both, so a file with only that gets both from it, at the
/// nearest choice. Anything else not on offer goes to the nearest choice too.
#[derive(Deserialize)]
#[serde(default)]
struct StoredViewer {
    window: Option<WindowPlace>,
    mini_window: Option<WindowPlace>,
    volume: u32,
    muted: bool,
    seek_seconds: Option<u32>,
    jump_back: Option<u32>,
    jump_forward: Option<u32>,
}

impl Default for StoredViewer {
    fn default() -> Self {
        let viewer = ViewerSettings::default();
        Self {
            window: viewer.window,
            mini_window: viewer.mini_window,
            volume: viewer.volume,
            muted: viewer.muted,
            seek_seconds: None,
            jump_back: None,
            jump_forward: None,
        }
    }
}

impl From<StoredViewer> for ViewerSettings {
    fn from(stored: StoredViewer) -> Self {
        let jump = |chosen: Option<u32>| {
            chosen
                .or(stored.seek_seconds)
                .map_or(DEFAULT_JUMP, nearest_jump)
        };
        Self {
            window: stored.window,
            mini_window: stored.mini_window,
            volume: stored.volume,
            muted: stored.muted,
            jump_back: jump(stored.jump_back),
            jump_forward: jump(stored.jump_forward),
        }
    }
}

impl Default for ViewerSettings {
    fn default() -> Self {
        Self {
            window: None,
            mini_window: None,
            volume: 100,
            muted: false,
            jump_back: DEFAULT_JUMP,
            jump_forward: DEFAULT_JUMP,
        }
    }
}

impl ViewerSettings {
    /// How far a jump back or forward goes, in seconds.
    pub fn jump(&self, forward: bool) -> u32 {
        if forward {
            self.jump_forward
        } else {
            self.jump_back
        }
    }

    /// The volume as a share of full, kept to at most full.
    pub fn loudness(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.volume.min(100) as f32 / 100.0
        }
    }
}

/// The user's choices. Anything missing from the file takes its default, so settings written
/// by another version still load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeSetting,
    /// Whether edits go to the project's own file without being asked.
    pub auto_save: bool,
    pub export_cuts: ExportCuts,
    /// Whether clips on picture rows show the shape of their sound. The older `waveforms` key was
    /// on by default and was written to everyone's file, so it is deliberately not read.
    pub waveforms_on_clips: bool,
    /// The same for sound rows, which holds sound files and sound detached from a video.
    pub waveforms_on_audio: bool,
    /// The graphics chip to run on. `None` is Automatic.
    pub gpu: Option<GpuChoice>,
    /// Where recordings are saved. `None` is `BareClip recordings` in Windows' Videos folder.
    pub recordings_folder: Option<PathBuf>,
    /// The microphone last recorded with, by name. `None` is Windows' default.
    pub microphone: Option<String>,
    /// Whether a recording counts down from 3 before it starts.
    pub countdown: bool,
    /// Whether the timeline plays from the playhead while recording, for a voice-over.
    pub play_while_recording: bool,
    /// What a screen recording takes besides the picture, and how.
    pub screen_pc_sound: bool,
    pub screen_microphone: bool,
    pub screen_frame_rate: u32,
    pub screen_pointer: bool,
    /// The camera last recorded with, by name. `None` is the first one plugged in.
    pub camera: Option<String>,
    /// The size and frame rate picked for that camera. `None` lets BareClip pick.
    pub camera_mode: Option<CameraModeChoice>,
    /// Whether a camera recording takes the microphone too.
    pub camera_microphone: bool,
    /// The quality every screen and camera recording starts on.
    pub recording_quality: RecordingQuality,
    /// The size every screen recording starts on.
    pub screen_size: RecordingSize,
    /// Whether recording one window takes only its program's sound rather than all PC sound.
    pub screen_app_sound_only: bool,
    /// The keys that stop and pause a screen recording, and turn its microphone on or off, from
    /// any program.
    pub stop_key: Shortcut,
    pub pause_key: Shortcut,
    pub microphone_key: Shortcut,
    /// Where the window was when it last closed. `None` opens it in the middle of the screen.
    pub window: Option<WindowPlace>,
    /// The player's own choices, kept apart so that the player and an editor open at the same
    /// time each save only their own.
    pub viewer: ViewerSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeSetting::System,
            auto_save: false,
            export_cuts: ExportCuts::FrameExact,
            waveforms_on_clips: false,
            waveforms_on_audio: false,
            gpu: None,
            recordings_folder: None,
            microphone: None,
            countdown: true,
            play_while_recording: true,
            screen_pc_sound: true,
            screen_microphone: false,
            screen_frame_rate: 30,
            screen_pointer: true,
            camera: None,
            camera_mode: None,
            camera_microphone: true,
            recording_quality: RecordingQuality::Balanced,
            screen_size: RecordingSize::Full,
            screen_app_sound_only: true,
            stop_key: Shortcut::STOP,
            pause_key: Shortcut::PAUSE,
            microphone_key: Shortcut::MICROPHONE,
            window: None,
            viewer: ViewerSettings::default(),
        }
    }
}

impl Settings {
    /// Whether a clip on this kind of row shows the shape of its sound.
    pub fn shows_waveform(&self, on_sound_row: bool) -> bool {
        if on_sound_row {
            self.waveforms_on_audio
        } else {
            self.waveforms_on_clips
        }
    }

    /// Whether this kind of file's sound shape needs reading. A video needs it for its sound rows
    /// too, because its sound can be detached onto one at any time.
    pub fn reads_sound_shape(&self, sound_only: bool) -> bool {
        self.waveforms_on_audio || (self.waveforms_on_clips && !sound_only)
    }

    /// Reads the settings. A missing or damaged file just means the defaults.
    pub fn load(folder: &Path) -> Self {
        fs::read_to_string(folder.join(SETTINGS_FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Saves what this window changed since `saved`, its settings when it last read or saved them.
    /// Everything else stays as the file has it, because another window may have changed it, and
    /// so do keys only a later version knows.
    pub fn save_changes(&self, saved: &mut Settings, folder: &Path) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let path = folder.join(SETTINGS_FILE);
        // Held until the new file is in place, so windows saving at the same moment take turns
        // rather than each writing over the other's change.
        let lock = open_lock(&lock_path(&path))?;
        lock.lock()?;
        let mut file = match fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_default(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Value::Null,
            Err(error) => return Err(error),
        };
        // A missing or damaged file has nothing to keep, so it gets every setting.
        let settings = match Settings::deserialize(&file) {
            Ok(current) => self.changes_over(saved, current)?,
            Err(_) => serde_json::to_value(self)?,
        };
        put_over(&mut file, settings);
        write_atomic(&path, serde_json::to_string_pretty(&file)?.as_bytes())?;
        *saved = self.clone();
        Ok(())
    }

    /// `current` with what differs between `saved` and these settings changed to match these.
    fn changes_over(&self, saved: &Settings, mut current: Settings) -> io::Result<Value> {
        // A camera's size means nothing to another camera, so the two go together.
        if (&self.camera, self.camera_mode) != (&saved.camera, saved.camera_mode) {
            current.camera.clone_from(&self.camera);
            current.camera_mode = self.camera_mode;
        }
        let mut current = serde_json::to_value(current)?;
        let mut saved = serde_json::to_value(saved)?;
        let mut mine = serde_json::to_value(self)?;
        // The player's choices are each a setting of their own. Any other group is one choice.
        take_changes(
            &mut current["viewer"],
            &saved["viewer"].take(),
            mine["viewer"].take(),
        );
        take_changes(&mut current, &saved, mine);
        Ok(current)
    }
}

/// Puts each of `mine` that differs from `saved` into `current`.
fn take_changes(current: &mut Value, saved: &Value, mine: Value) {
    let Value::Object(mine) = mine else {
        return;
    };
    for (key, value) in mine {
        if value != saved[&key] {
            current[&key] = value;
        }
    }
}

/// Writes settings over a file's, leaving keys in the file that the settings don't have.
fn put_over(file: &mut Value, settings: Value) {
    match (file, settings) {
        (Value::Object(file), Value::Object(settings)) => {
            for (key, value) in settings {
                put_over(file.entry(key).or_insert(Value::Null), value);
            }
        }
        (file, settings) => *file = settings,
    }
}

/// A recovery copy: the project, and which file it would be saved to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredRecord", into = "StoredRecord")]
pub struct RecoveryRecord {
    pub saved_path: Option<PathBuf>,
    pub project: ProjectFile,
    /// The project's own file holds work that isn't here, so Auto Save would drop it from there.
    pub parts_missing: bool,
}

/// A recovery copy as it is written down. Text can't hold a path that isn't valid Unicode, so one
/// goes in `odd_path` instead, as the numbers Windows keeps it as. A version that doesn't know
/// that field restores the work as a project that hasn't been saved yet.
#[derive(Serialize, Deserialize)]
struct StoredRecord {
    saved_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    odd_path: Option<Vec<u16>>,
    project: ProjectFile,
    #[serde(default)]
    parts_missing: bool,
}

impl From<RecoveryRecord> for StoredRecord {
    fn from(record: RecoveryRecord) -> Self {
        let (odd_path, saved_path) = match record.saved_path {
            Some(path) if path.to_str().is_none() => {
                (Some(path.as_os_str().encode_wide().collect()), None)
            }
            path => (None, path),
        };
        Self {
            saved_path,
            odd_path,
            project: record.project,
            parts_missing: record.parts_missing,
        }
    }
}

impl From<StoredRecord> for RecoveryRecord {
    fn from(stored: StoredRecord) -> Self {
        let odd_path = stored
            .odd_path
            .map(|path| OsString::from_wide(&path).into());
        Self {
            saved_path: stored.saved_path.or(odd_path),
            project: stored.project,
            parts_missing: stored.parts_missing,
        }
    }
}

impl RecoveryRecord {
    pub fn read(path: &Path) -> Result<Self, ProjectError> {
        // The version comes first, so a copy from a newer BareClip isn't taken for a damaged one.
        #[derive(Deserialize)]
        struct Copy {
            project: Version,
        }
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let damaged = |error: serde_json::Error| ProjectError::Damaged(error.to_string());
        let text = fs::read(path).map_err(ProjectError::Io)?;
        let Version { version } = serde_json::from_slice::<Copy>(&text)
            .map_err(damaged)?
            .project;
        if version > CURRENT_VERSION {
            return Err(ProjectError::TooNew(version));
        }
        serde_json::from_slice(&text).map_err(damaged)
    }
}

/// This run's recovery copy. It holds a lock for as long as the app runs, and Windows drops
/// that lock when the process ends however it ends. A copy nobody holds the lock on therefore
/// belongs to a run that never closed properly, while one from another open window is left
/// alone.
pub struct Recovery {
    path: PathBuf,
    /// Held only to keep the lock.
    lock: Option<File>,
    worker: Option<JoinHandle<io::Result<()>>>,
    problem: Option<String>,
    /// The last copy could not be written, which is only a problem worth reporting the first time.
    failing: bool,
    /// The copy this run's work was restored from, until this run's own is safely on disk.
    replaces: Option<RecoveryCopy>,
}

fn lock_path(recovery: &Path) -> PathBuf {
    recovery.with_extension(LOCK_EXTENSION)
}

fn open_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
}

impl Recovery {
    pub fn start(app_folder: &Path) -> io::Result<Self> {
        let folder = app_folder.join(RECOVERY_FOLDER);
        fs::create_dir_all(&folder)?;
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let name = format!("{}-{started}.{RECOVERY_EXTENSION}", std::process::id());
        let path = folder.join(name);
        let lock = open_lock(&lock_path(&path))?;
        lock.lock()?;
        Ok(Self {
            path,
            lock: Some(lock),
            worker: None,
            problem: None,
            failing: false,
            replaces: None,
        })
    }

    /// Whether a copy is still being written.
    pub fn is_busy(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    fn finish_worker(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };
        match worker.join() {
            Ok(Ok(())) => {
                self.failing = false;
                if let Some(old) = self.replaces.take() {
                    old.discard();
                }
            }
            Ok(Err(error)) => {
                if !std::mem::replace(&mut self.failing, true) {
                    self.problem = Some(format!("Your work could not be autosaved. {error}"));
                }
            }
            Err(_) => {}
        }
    }

    /// Writes a copy on another thread, so it can never hold up the interface.
    pub fn write(&mut self, record: &RecoveryRecord) {
        self.finish_worker();
        let path = self.path.clone();
        let text = serde_json::to_string(record).map_err(io::Error::other);
        self.worker = Some(thread::spawn(move || write_atomic(&path, text?.as_bytes())));
    }

    /// Writes the copy that takes over from the one the work was restored from, which goes once
    /// a write has succeeded.
    pub fn write_in_place_of(&mut self, record: &RecoveryRecord, old: RecoveryCopy) {
        self.finish_worker();
        self.replaces = Some(old);
        self.write(record);
    }

    /// Removes the copy, because the work is safe or was thrown away on purpose.
    pub fn clear(&mut self) {
        self.finish_worker();
        self.failing = false;
        let _ = fs::remove_file(&self.path);
        if let Some(old) = self.replaces.take() {
            old.discard();
        }
    }

    /// Whether the last copy could not be written, so it has to be tried again.
    pub fn is_failing(&self) -> bool {
        self.failing
    }

    /// Why copies can't be written, once each time that starts.
    pub fn take_problem(&mut self) -> Option<String> {
        if !self.is_busy() {
            self.finish_worker();
        }
        self.problem.take()
    }

    #[cfg(test)]
    pub fn wait(&mut self) {
        self.finish_worker();
    }

    /// Lets go of the lock without tidying up, as a crash would.
    #[cfg(test)]
    pub fn abandon(mut self) {
        self.finish_worker();
        self.lock = None;
    }
}

impl Drop for Recovery {
    fn drop(&mut self) {
        self.finish_worker();
        self.lock = None;
        let _ = fs::remove_file(lock_path(&self.path));
    }
}

/// A recovery copy left by a run that didn't close properly. Holding its lock keeps other windows
/// from offering it as well, and letting go of it without discarding it leaves it for a later run.
pub struct RecoveryCopy {
    path: PathBuf,
    /// When it was last written.
    pub written: SystemTime,
    lock: File,
}

impl RecoveryCopy {
    pub fn read(&self) -> Result<RecoveryRecord, ProjectError> {
        RecoveryRecord::read(&self.path)
    }

    /// Removes the copy, because it has been dealt with.
    pub fn discard(self) {
        let Self { path, lock, .. } = self;
        // The copy goes before its lock does, so no other window can take it in between.
        let _ = fs::remove_file(&path);
        drop(lock);
        let _ = fs::remove_file(lock_path(&path));
    }
}

/// Recovery copies left by runs that didn't close properly, newest first.
pub fn orphaned_recoveries(app_folder: &Path) -> Vec<RecoveryCopy> {
    let Ok(entries) = fs::read_dir(app_folder.join(RECOVERY_FOLDER)) else {
        return Vec::new();
    };
    let mut found: Vec<RecoveryCopy> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == RECOVERY_EXTENSION)
        })
        .filter_map(|path| {
            let lock = open_lock(&lock_path(&path)).ok()?;
            if matches!(lock.try_lock(), Err(TryLockError::WouldBlock)) {
                return None;
            }
            let written = fs::metadata(&path)
                .and_then(|metadata| metadata.modified())
                .unwrap_or(UNIX_EPOCH);
            Some(RecoveryCopy {
                path,
                written,
                lock,
            })
        })
        .collect();
    found.sort_by_key(|copy| std::cmp::Reverse(copy.written));
    found
}

/// How long a half-written file must have been left before it counts as left behind by a run
/// that stopped mid-save, so one that another open window is writing now is never removed.
const LEFT_BEHIND_AFTER: Duration = Duration::from_secs(60);

/// Removes half-written files that runs stopped mid-save left in the app's folders.
pub fn remove_left_behind_writes(app_folder: &Path) {
    let now = SystemTime::now();
    let folders = [
        app_folder.to_owned(),
        app_folder.join(RECOVERY_FOLDER),
        app_folder.join(RECORDING_FOLDER),
    ];
    for folder in folders {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let half_written = path
                .extension()
                .is_some_and(|extension| extension == TEMPORARY_EXTENSION);
            let old_enough = entry.metadata().is_ok_and(|metadata| {
                metadata.is_file()
                    && metadata.modified().is_ok_and(|at| {
                        now.duration_since(at)
                            .is_ok_and(|since| since >= LEFT_BEHIND_AFTER)
                    })
            });
            if half_written && old_enough {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Removes a recording's marker that has been dealt with.
pub fn discard_recovery(path: &Path) {
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(lock_path(path));
}

/// Says a recording is under way, for as long as this lives, so that if BareClip ends without
/// stopping it the next run can offer to add what was recorded. It holds a lock that Windows lets
/// go of however the process ends, like a recovery copy's.
pub struct RecordingMarker {
    path: PathBuf,
    lock: File,
}

impl RecordingMarker {
    pub fn start(app_folder: &Path, recording: &Path) -> io::Result<Self> {
        let folder = app_folder.join(RECORDING_FOLDER);
        fs::create_dir_all(&folder)?;
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let path = folder.join(format!(
            "{}-{started}.{RECORDING_EXTENSION}",
            std::process::id()
        ));
        let lock = open_lock(&lock_path(&path))?;
        lock.lock()?;
        write_atomic(&path, recording.to_string_lossy().as_bytes())?;
        Ok(Self { path, lock })
    }

    /// The recording stopped properly, so there is nothing to offer.
    pub fn finish(self) {
        let Self { path, lock } = self;
        drop(lock);
        discard_recovery(&path);
    }
}

/// A recording a run didn't stop, because it crashed or was closed mid-recording: the marker,
/// and the file it was writing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutShort {
    pub marker: PathBuf,
    pub file: PathBuf,
}

/// Recordings left by runs that ended without stopping them, whose files are still there. One on a
/// drive that isn't there now is kept for a later start, when it may be plugged in again.
pub fn cut_short_recordings(app_folder: &Path) -> Vec<CutShort> {
    let Ok(entries) = fs::read_dir(app_folder.join(RECORDING_FOLDER)) else {
        return Vec::new();
    };
    let mut found: Vec<CutShort> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == RECORDING_EXTENSION)
        })
        .filter(|path| {
            open_lock(&lock_path(path))
                .is_ok_and(|lock| !matches!(lock.try_lock(), Err(TryLockError::WouldBlock)))
        })
        .filter_map(|marker| {
            let file = PathBuf::from(fs::read_to_string(&marker).ok()?);
            if file.is_file() {
                Some(CutShort { marker, file })
            } else {
                let drive_gone = file.is_absolute()
                    && (file.ancestors().last()).is_some_and(|drive| !drive.exists());
                if !drive_gone {
                    // Nothing was kept, so there is nothing to offer.
                    discard_recovery(&marker);
                }
                None
            }
        })
        .collect();
    found.sort_by(|a, b| a.file.cmp(&b.file));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_folders::test_folder;
    use std::{
        process::{Command, Stdio},
        time::Instant,
    };

    fn temporary_folder(name: &str) -> PathBuf {
        let folder =
            test_folder("bareclip-storage-tests").join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).expect("the folder can be created");
        folder
    }

    /// A file last changed `age` ago.
    fn written_ago(path: &Path, age: Duration) -> PathBuf {
        fs::write(path, "half").expect("it can be written");
        File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(SystemTime::now() - age))
            .expect("its date can be set");
        path.to_owned()
    }

    #[test]
    fn half_written_files_left_by_a_stopped_run_are_removed_and_nothing_else() {
        let folder = temporary_folder("left-behind");
        let recovery = folder.join(RECOVERY_FOLDER);
        let recording = folder.join(RECORDING_FOLDER);
        fs::create_dir_all(&recovery).expect("the folder can be created");
        fs::create_dir_all(&recording).expect("the folder can be created");
        let hour = Duration::from_secs(3600);
        let left = [
            written_ago(&folder.join("settings.json.tmp"), hour),
            written_ago(&folder.join("settings.json.4312-7.tmp"), hour),
            written_ago(&recovery.join("1-2.recovery.4312-8.tmp"), hour),
            written_ago(&recording.join("1-2.recording.4312-9.tmp"), hour),
        ];
        let kept = [
            written_ago(&folder.join("settings.json.4312-10.tmp"), Duration::ZERO),
            written_ago(&folder.join(SETTINGS_FILE), hour),
            written_ago(&recovery.join("1-2.recovery"), hour),
        ];
        fs::create_dir(folder.join("a folder.tmp")).expect("the folder can be created");

        remove_left_behind_writes(&folder);

        for path in left {
            assert!(!path.exists(), "{} is removed", path.display());
        }
        for path in kept {
            assert!(path.exists(), "{} is kept", path.display());
        }
        assert!(
            folder.join("a folder.tmp").is_dir(),
            "only files are removed"
        );
    }

    #[test]
    fn nothing_to_tidy_is_fine() {
        remove_left_behind_writes(&std::env::temp_dir().join("bareclip-storage-tests-none"));
    }

    fn record(name: &str) -> RecoveryRecord {
        RecoveryRecord {
            saved_path: Some(PathBuf::from(r"D:\work\a.bareclip")),
            project: ProjectFile {
                name: name.to_owned(),
                ..ProjectFile::default()
            },
            parts_missing: false,
        }
    }

    #[test]
    fn the_player_and_an_editor_each_save_only_their_own_choices() {
        let folder = temporary_folder("settings-shared");
        let mut read = Settings::load(&folder);
        let mut editor = read.clone();
        let place = WindowPlace {
            left: 10,
            top: 20,
            right: 1290,
            bottom: 740,
            maximized: false,
        };
        let viewer = ViewerSettings {
            window: Some(place),
            volume: 40,
            muted: true,
            jump_back: 10,
            jump_forward: 30,
            ..ViewerSettings::default()
        };
        let mut player = Settings {
            viewer: viewer.clone(),
            theme: ThemeSetting::Dark,
            ..read.clone()
        };
        let mut player_read = read.clone();
        player.save_changes(&mut player_read, &folder).unwrap();

        // The editor read the file before the player saved, and saves afterwards.
        editor.auto_save = true;
        editor.save_changes(&mut read, &folder).unwrap();

        let saved = Settings::load(&folder);
        assert!(saved.auto_save, "the editor's change is kept");
        assert_eq!(saved.viewer, viewer, "the player's changes are kept");
        assert_eq!(saved.theme, ThemeSetting::Dark, "and so is its theme");

        player.viewer = ViewerSettings::default();
        player.theme = ThemeSetting::Light;
        player.save_changes(&mut player_read, &folder).unwrap();
        let saved = Settings::load(&folder);
        assert!(
            saved.auto_save,
            "the player leaves the editor's choices alone"
        );
        assert_eq!(saved.viewer, ViewerSettings::default());
        assert_eq!(saved.theme, ThemeSetting::Light, "the theme is shared");
    }

    #[test]
    fn a_camera_and_its_size_are_saved_together() {
        let folder = temporary_folder("settings-camera");
        let mut first_read = Settings::load(&folder);
        let mut second_read = first_read.clone();
        let first = Settings {
            camera: Some("Desk camera".to_owned()),
            camera_mode: Some(CameraModeChoice {
                width: 1280,
                height: 720,
                rate: (30, 1),
            }),
            ..first_read.clone()
        };
        first.save_changes(&mut first_read, &folder).unwrap();

        // Neither window had a size picked, so only the camera differs in the second.
        let second = Settings {
            camera: Some("Laptop camera".to_owned()),
            ..second_read.clone()
        };
        second.save_changes(&mut second_read, &folder).unwrap();

        let saved = Settings::load(&folder);
        assert_eq!(saved.camera, second.camera);
        assert_eq!(saved.camera_mode, None, "the other camera's size goes");
    }

    #[test]
    fn a_damaged_or_missing_settings_file_gets_every_setting() {
        let folder = temporary_folder("settings-repaired");
        let mut read = Settings {
            auto_save: true,
            ..Settings::default()
        };
        let mut settings = read.clone();
        for countdown in [false, true] {
            settings.countdown = countdown;
            settings.save_changes(&mut read, &folder).unwrap();
            assert_eq!(Settings::load(&folder), settings);
            fs::write(folder.join(SETTINGS_FILE), "not json").unwrap();
        }
    }

    #[test]
    fn settings_that_cannot_be_read_are_left_alone_and_saved_next_time() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = temporary_folder("settings-held");
        let mut read = Settings::default();
        let mut settings = Settings {
            auto_save: true,
            ..Settings::default()
        };
        settings.save_changes(&mut read, &folder).unwrap();
        let before = fs::read(folder.join(SETTINGS_FILE)).unwrap();
        let held = File::options()
            .read(true)
            .share_mode(0)
            .open(folder.join(SETTINGS_FILE))
            .unwrap();

        settings.countdown = false;
        assert!(settings.save_changes(&mut read, &folder).is_err());

        drop(held);
        assert_eq!(fs::read(folder.join(SETTINGS_FILE)).unwrap(), before);
        settings.save_changes(&mut read, &folder).unwrap();
        assert_eq!(Settings::load(&folder), settings, "the change isn't lost");
    }

    /// Says which folder, and which of the settings, a saving helper process works on.
    const SAVER_FOLDER: &str = "BARECLIP_TEST_SETTINGS_FOLDER";
    const SAVER_NUMBER: &str = "BARECLIP_TEST_SETTINGS_NUMBER";
    const SAVERS: usize = 4;

    /// Not a test of its own: `windows_saving_at_the_same_moment_keep_each_others_changes` runs
    /// it in processes of their own, each changing one setting again and again.
    #[test]
    fn save_one_setting_again_and_again() {
        let Some(folder) = std::env::var_os(SAVER_FOLDER).map(PathBuf::from) else {
            return;
        };
        let number: usize = std::env::var(SAVER_NUMBER).unwrap().parse().unwrap();
        let mut read = Settings::load(&folder);
        let mut settings = read.clone();
        fs::write(folder.join(format!("ready-{number}")), "").unwrap();
        while !folder.join("go").exists() {
            std::thread::sleep(Duration::from_millis(1));
        }
        fn setting(settings: &mut Settings, number: usize) -> &mut u32 {
            match number {
                0 => &mut settings.screen_frame_rate,
                1 => &mut settings.viewer.volume,
                2 => &mut settings.stop_key.key,
                _ => &mut settings.pause_key.key,
            }
        }
        for value in 1000..1050 {
            *setting(&mut settings, number) = value;
            settings.save_changes(&mut read, &folder).unwrap();
            let mut saved = Settings::load(&folder);
            assert_eq!(*setting(&mut saved, number), value, "setting {number}");
        }
    }

    #[test]
    fn windows_saving_at_the_same_moment_keep_each_others_changes() {
        let folder = temporary_folder("settings-together");
        let savers: Vec<_> = (0..SAVERS)
            .map(|number| {
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "storage::tests::save_one_setting_again_and_again",
                    ])
                    .env(SAVER_FOLDER, &folder)
                    .env(SAVER_NUMBER, number.to_string())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("the helper starts")
            })
            .collect();
        let started = Instant::now();
        while !(0..SAVERS).all(|number| folder.join(format!("ready-{number}")).exists())
            && started.elapsed() < Duration::from_secs(30)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        // Written even if one never got ready, so none is left waiting.
        fs::write(folder.join("go"), "").unwrap();
        for mut saver in savers {
            assert!(saver.wait().unwrap().success(), "a change was lost");
        }
        let saved = Settings::load(&folder);
        assert_eq!(
            [
                saved.screen_frame_rate,
                saved.viewer.volume,
                saved.stop_key.key,
                saved.pause_key.key,
            ],
            [1049; SAVERS]
        );
    }

    #[test]
    fn the_jumps_and_volume_stay_within_what_settings_offer() {
        let mut viewer = ViewerSettings::default();
        assert_eq!((viewer.jump(false), viewer.jump(true)), (5, 5));
        assert_eq!(viewer.loudness(), 1.0);
        viewer.volume = 250;
        assert_eq!(viewer.loudness(), 1.0);
        viewer.volume = 30;
        assert!((viewer.loudness() - 0.3).abs() < 1e-6);
        viewer.muted = true;
        assert_eq!(viewer.loudness(), 0.0);

        let folder = temporary_folder("settings-viewer-old");
        fs::write(folder.join(SETTINGS_FILE), r#"{"auto_save": true}"#).unwrap();
        assert_eq!(
            Settings::load(&folder).viewer,
            ViewerSettings::default(),
            "a file from before the player gets the player's defaults"
        );
        fs::write(
            folder.join(SETTINGS_FILE),
            r#"{"viewer": {"seek_seconds": 9}}"#,
        )
        .unwrap();
        let viewer = Settings::load(&folder).viewer;
        assert_eq!(
            (viewer.jump(false), viewer.jump(true)),
            (10, 10),
            "the one jump of before sets both, at the nearest choice"
        );
        assert_eq!(viewer.volume, 100, "what's missing takes its default");
        fs::write(
            folder.join(SETTINGS_FILE),
            r#"{"viewer": {"seek_seconds": 9, "jump_back": 60, "jump_forward": 12}}"#,
        )
        .unwrap();
        let viewer = Settings::load(&folder).viewer;
        assert_eq!(
            (viewer.jump(false), viewer.jump(true)),
            (30, 10),
            "set jumps win, and go to the nearest choice"
        );
    }

    #[test]
    fn a_jump_goes_to_the_nearest_choice_the_shorter_of_two_as_near() {
        for (seconds, nearest) in [
            (0, 5),
            (1, 5),
            (7, 5),
            (8, 10),
            (12, 10),
            (13, 15),
            (25, 20),
            (26, 30),
            (600, 30),
        ] {
            assert_eq!(nearest_jump(seconds), nearest, "{seconds}");
        }
        for choice in JUMP_CHOICES {
            assert_eq!(nearest_jump(choice), choice);
        }
    }

    #[test]
    fn settings_start_at_their_defaults_when_there_is_no_file() {
        let folder = temporary_folder("settings-none");

        assert_eq!(Settings::load(&folder), Settings::default());
    }

    #[test]
    fn settings_come_back_as_they_were_saved() {
        let folder = temporary_folder("settings-saved");
        let settings = Settings {
            theme: ThemeSetting::Light,
            auto_save: true,
            export_cuts: ExportCuts::Fastest,
            waveforms_on_clips: true,
            waveforms_on_audio: true,
            gpu: Some(GpuChoice {
                vendor: 0x1002,
                device: 0x1638,
            }),
            recordings_folder: Some(PathBuf::from(r"D:\Recordings")),
            microphone: Some("Headset microphone".to_owned()),
            countdown: false,
            play_while_recording: false,
            screen_pc_sound: false,
            screen_microphone: true,
            screen_frame_rate: 60,
            screen_pointer: false,
            camera: Some("Desk camera".to_owned()),
            camera_mode: Some(CameraModeChoice {
                width: 1280,
                height: 720,
                rate: (10_000_000, 333_333),
            }),
            camera_microphone: false,
            recording_quality: RecordingQuality::Smaller,
            screen_size: RecordingSize::P720,
            screen_app_sound_only: false,
            stop_key: Shortcut {
                ctrl: false,
                alt: false,
                shift: false,
                key: 0x78,
            },
            pause_key: Shortcut {
                ctrl: true,
                alt: true,
                shift: false,
                key: u32::from(b'9'),
            },
            microphone_key: Shortcut {
                ctrl: false,
                alt: true,
                shift: false,
                key: 0x7B,
            },
            window: Some(WindowPlace {
                left: -1500,
                top: 40,
                right: -220,
                bottom: 840,
                maximized: true,
            }),
            viewer: ViewerSettings {
                volume: 35,
                muted: true,
                jump_back: 15,
                jump_forward: 20,
                ..ViewerSettings::default()
            },
        };

        settings
            .save_changes(&mut Settings::default(), &folder)
            .expect("they can be saved");

        assert_eq!(Settings::load(&folder), settings);
    }

    #[test]
    fn a_smaller_recording_size_keeps_the_shape_and_never_grows() {
        let screen = (2560, 1440);
        assert_eq!(RecordingSize::Full.video_size(screen), None);
        assert_eq!(RecordingSize::P1080.video_size(screen), Some((1920, 1080)));
        assert_eq!(RecordingSize::P720.video_size(screen), Some((1280, 720)));
        assert_eq!(RecordingSize::P480.video_size(screen), Some((854, 480)));
        // An odd-shaped window keeps its shape, at even sizes.
        assert_eq!(
            RecordingSize::P480.video_size((1000, 601)),
            Some((798, 480))
        );
        // A size as large as what's recorded, or larger, means its own size.
        let laptop = (1920, 1080);
        assert!(!RecordingSize::P1080.fits(laptop));
        assert_eq!(RecordingSize::P1080.video_size(laptop), None);
        assert_eq!(RecordingSize::P1080.for_source(laptop), RecordingSize::Full);
        assert_eq!(RecordingSize::P720.for_source(laptop), RecordingSize::P720);
        assert!(RecordingSize::Full.fits((2, 2)));
    }

    #[test]
    fn recording_quality_is_the_export_windows_quality() {
        use bareclip_media::Quality;
        let qualities: Vec<Quality> = RecordingQuality::ALL.into_iter().map(Into::into).collect();
        assert_eq!(qualities, Quality::ALL);
        assert_eq!(RecordingQuality::default(), RecordingQuality::Balanced);
    }

    #[test]
    fn the_recording_keys_start_where_they_always_were() {
        let settings = Settings::default();
        assert_eq!(settings.stop_key.name(), "Ctrl+Alt+Shift+R");
        assert_eq!(settings.pause_key.name(), "Ctrl+Alt+Shift+P");
        assert_eq!(settings.microphone_key.name(), "Ctrl+Alt+Shift+M");
        assert!(settings.screen_app_sound_only);
    }

    #[test]
    fn a_damaged_settings_file_means_the_defaults() {
        let folder = temporary_folder("settings-damaged");
        fs::write(folder.join(SETTINGS_FILE), "not json").expect("it can be written");

        assert_eq!(Settings::load(&folder), Settings::default());
    }

    #[test]
    fn settings_missing_from_the_file_take_their_defaults() {
        let folder = temporary_folder("settings-partial");
        fs::write(folder.join(SETTINGS_FILE), r#"{"theme":"dark"}"#).expect("it can be written");

        let settings = Settings::load(&folder);

        assert_eq!(settings.theme, ThemeSetting::Dark);
        assert!(!settings.auto_save);
        assert_eq!(settings.gpu, None, "the chip starts on Automatic");
    }

    #[test]
    fn settings_from_when_autosave_had_an_interval_still_load() {
        let folder = temporary_folder("settings-old");
        fs::write(
            folder.join(SETTINGS_FILE),
            r#"{"theme":"light","autosave_seconds":30,"waveforms":false}"#,
        )
        .expect("it can be written");

        let settings = Settings::load(&folder);

        assert_eq!(settings.theme, ThemeSetting::Light);
        assert!(!settings.auto_save);
    }

    #[test]
    fn waveforms_start_off_even_for_settings_saved_with_them_on() {
        let folder = temporary_folder("settings-waveforms");
        assert!(!Settings::default().waveforms_on_clips);
        assert!(!Settings::default().waveforms_on_audio);
        fs::write(
            folder.join(SETTINGS_FILE),
            r#"{"theme":"dark","thumbnails":false,"waveforms":true}"#,
        )
        .expect("it can be written");

        let settings = Settings::load(&folder);

        assert_eq!(settings.theme, ThemeSetting::Dark);
        assert!(!settings.waveforms_on_clips);
        assert!(!settings.waveforms_on_audio);
    }

    #[test]
    fn clips_and_audio_each_have_their_own_waveform_setting() {
        let clips_only = Settings {
            waveforms_on_clips: true,
            ..Settings::default()
        };
        assert!(clips_only.shows_waveform(false));
        assert!(!clips_only.shows_waveform(true));
        assert!(clips_only.reads_sound_shape(false));
        assert!(!clips_only.reads_sound_shape(true), "no clip would show it");

        let audio_only = Settings {
            waveforms_on_audio: true,
            ..Settings::default()
        };
        assert!(!audio_only.shows_waveform(false));
        assert!(audio_only.shows_waveform(true));
        assert!(audio_only.reads_sound_shape(true));
        assert!(
            audio_only.reads_sound_shape(false),
            "a video's sound can be detached onto a sound row"
        );

        assert!(!Settings::default().reads_sound_shape(false));
        assert!(!Settings::default().reads_sound_shape(true));
    }

    #[test]
    fn a_copy_from_a_run_still_going_is_left_alone() {
        let folder = temporary_folder("live");
        let mut running = Recovery::start(&folder).expect("it can start");
        running.write(&record("in use"));
        running.wait();

        assert!(orphaned_recoveries(&folder).is_empty());
    }

    #[test]
    fn a_copy_from_a_run_that_stopped_suddenly_is_found_and_can_be_read() {
        let folder = temporary_folder("crashed");
        let mut crashed = Recovery::start(&folder).expect("it can start");
        crashed.write(&record("lost work"));
        crashed.abandon();

        let mut found = orphaned_recoveries(&folder);

        assert_eq!(found.len(), 1);
        let copy = found.remove(0);
        let back = copy.read().expect("it can be read");
        assert_eq!(back, record("lost work"));

        copy.discard();
        assert!(orphaned_recoveries(&folder).is_empty());
    }

    #[test]
    fn a_copy_keeps_a_project_path_that_isnt_unicode() {
        let odd = OsString::from_wide(&[0x61, 0xD83D, 0x62]);
        let work = RecoveryRecord {
            saved_path: Some(Path::new(r"D:\work").join(odd)),
            ..record("half an emoji")
        };
        let folder = temporary_folder("odd-path");
        let mut crashed = Recovery::start(&folder).expect("it can start");
        crashed.write(&work);
        crashed.abandon();

        let copy = orphaned_recoveries(&folder).remove(0);

        assert_eq!(copy.read().expect("it can be read"), work);
        // Versions before this one bring the work back as a project not saved yet.
        let text = fs::read(&copy.path).expect("it can be read");
        let seen: Value = serde_json::from_slice(&text).expect("it is JSON");
        assert_eq!(seen["saved_path"], Value::Null);
        assert_eq!(seen["project"]["name"], "half an emoji");
    }

    #[test]
    fn copies_from_before_odd_paths_still_open_and_ordinary_ones_look_the_same() {
        let text =
            r#"{"saved_path":"D:\\work\\a.bareclip","project":PROJECT,"parts_missing":false}"#;
        let project = serde_json::to_string(&record("x").project).expect("it can be written");
        let text = text.replace("PROJECT", &project);

        let back: RecoveryRecord = serde_json::from_str(&text).expect("it can be read");

        assert_eq!(back, record("x"));
        assert_eq!(
            serde_json::to_string(&back).expect("it can be written"),
            text
        );
    }

    #[test]
    fn closing_normally_after_clearing_leaves_nothing_to_recover() {
        let folder = temporary_folder("clean");
        let mut recovery = Recovery::start(&folder).expect("it can start");
        recovery.write(&record("safe"));
        recovery.clear();
        drop(recovery);

        assert!(orphaned_recoveries(&folder).is_empty());
        let left = fs::read_dir(folder.join(RECOVERY_FOLDER)).expect("it can be listed");
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_run_with_nothing_written_leaves_nothing_to_recover() {
        let folder = temporary_folder("nothing");
        Recovery::start(&folder).expect("it can start").abandon();

        assert!(orphaned_recoveries(&folder).is_empty());
    }

    #[test]
    fn the_newest_copy_comes_first() {
        let folder = temporary_folder("order");
        for name in ["older", "newer"] {
            let mut crashed = Recovery::start(&folder).expect("it can start");
            crashed.write(&record(name));
            crashed.abandon();
            std::thread::sleep(Duration::from_millis(30));
        }

        let found = orphaned_recoveries(&folder);

        let first = found[0].read().expect("it can be read");
        assert_eq!(first.project.name, "newer");
    }

    #[test]
    fn a_failed_write_is_reported() {
        let folder = temporary_folder("fails");
        let mut recovery = Recovery::start(&folder).expect("it can start");
        // A folder where the copy has to go makes the write fail.
        fs::create_dir(&recovery.path).expect("the folder can be created");

        recovery.write(&record("x"));
        recovery.wait();

        assert!(recovery.take_problem().is_some());
        assert!(recovery.take_problem().is_none());
    }

    #[test]
    fn a_recording_stopped_properly_is_not_offered() {
        let folder = temporary_folder("recording-stopped");
        let file = folder.join("Microphone.m4a");
        fs::write(&file, "sound").expect("written");
        let marker = RecordingMarker::start(&folder, &file).expect("it starts");
        assert!(cut_short_recordings(&folder).is_empty(), "still recording");
        marker.finish();
        assert!(cut_short_recordings(&folder).is_empty());
        assert!(file.exists(), "the recording itself is never touched");
    }

    #[test]
    fn a_recording_a_run_never_stopped_is_offered_once_its_lock_is_gone() {
        let folder = temporary_folder("recording-cut-short");
        let file = folder.join("Microphone.m4a");
        fs::write(&file, "sound").expect("written");
        drop(RecordingMarker::start(&folder, &file).expect("it starts"));
        let found = cut_short_recordings(&folder);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file, file);
        discard_recovery(&found[0].marker);
        assert!(cut_short_recordings(&folder).is_empty());
    }

    fn recording_markers(folder: &Path) -> Vec<PathBuf> {
        fs::read_dir(folder.join(RECORDING_FOLDER))
            .expect("the folder is there")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == RECORDING_EXTENSION)
            })
            .collect()
    }

    #[test]
    fn a_cut_short_recording_with_no_file_is_forgotten() {
        let folder = temporary_folder("recording-no-file");
        let drive_there = ["never made.m4a", r"gone too\never made.m4a"];
        for missing in drive_there.map(|name| folder.join(name)) {
            drop(RecordingMarker::start(&folder, &missing).expect("it starts"));
            assert!(cut_short_recordings(&folder).is_empty());
            let left = recording_markers(&folder);
            assert!(left.is_empty(), "the marker was tidied away: {left:?}");
        }
    }

    #[test]
    fn a_cut_short_recording_on_a_missing_drive_is_kept_until_it_is_back() {
        let folder = temporary_folder("recording-no-drive");
        let drive = ('D'..='Z')
            .rev()
            .map(|letter| PathBuf::from(format!(r"{letter}:\")))
            .find(|drive| !drive.exists())
            .expect("a letter no drive has");
        let file = drive.join("recordings").join("Microphone.m4a");
        drop(RecordingMarker::start(&folder, &file).expect("it starts"));
        for start in 1..=3 {
            assert!(cut_short_recordings(&folder).is_empty());
            assert_eq!(recording_markers(&folder).len(), 1, "start {start}");
        }
        // The drive is back, as far as the marker can tell.
        let back = folder.join("Microphone.m4a");
        fs::write(&back, "sound").expect("written");
        let marker = recording_markers(&folder).remove(0);
        fs::write(&marker, back.to_string_lossy().as_bytes()).expect("written");
        assert_eq!(
            cut_short_recordings(&folder),
            [CutShort { marker, file: back }]
        );
    }

    const HOLDER_FOLDER: &str = "BARECLIP_RECOVERY_HOLDER";

    /// Not a test itself: `killing_the_process_releases_its_copy` runs it as another process.
    #[test]
    #[ignore = "only runs as a helper of another test"]
    fn hold_a_recovery_copy_until_killed() {
        let Some(folder) = std::env::var_os(HOLDER_FOLDER) else {
            return;
        };
        let mut recovery = Recovery::start(Path::new(&folder)).expect("it can start");
        recovery.write(&record("from another process"));
        recovery.wait();
        fs::write(Path::new(&folder).join("ready"), "").expect("it can be written");
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn killing_the_process_releases_its_copy() {
        let folder = temporary_folder("killed");
        let mut holder = Command::new(std::env::current_exe().expect("the test knows its path"))
            .args([
                "--ignored",
                "--exact",
                "storage::tests::hold_a_recovery_copy_until_killed",
            ])
            .env(HOLDER_FOLDER, &folder)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the helper starts");
        let started = Instant::now();
        while !folder.join("ready").exists() {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "it never got ready"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            orphaned_recoveries(&folder).is_empty(),
            "the copy belongs to a process that is still running"
        );

        holder.kill().expect("the helper can be killed");
        holder.wait().expect("the helper ends");

        let found = orphaned_recoveries(&folder);
        assert_eq!(found.len(), 1);
        let back = found[0].read().expect("it can be read");
        assert_eq!(back.project.name, "from another process");
    }
}
