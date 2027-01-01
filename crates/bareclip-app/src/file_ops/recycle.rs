//! The Recycle Bin. Asked quietly, Windows deletes a file it can't recycle for good, so a file
//! goes there only once the bin's own settings and Windows itself both say it will be kept.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
};

use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            COPYENGINE_E_CANCELLED, COPYENGINE_E_RECYCLE_BIN_NOT_FOUND,
            COPYENGINE_E_RECYCLE_FORCE_NUKE, COPYENGINE_E_RECYCLE_SIZE_TOO_BIG,
            COPYENGINE_E_SHARING_VIOLATION_SRC, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
            FOF_SILENT, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOLDERID_Desktop,
            FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
            FOLDERID_Videos, FileOperation, IFileOperation, IFileOperationProgressSink,
            IFileOperationProgressSink_Impl, IShellItem, KF_FLAG_DEFAULT,
            SHCreateItemFromParsingName, SHGetKnownFolderPath, TSF_DELETE_RECYCLE_IF_POSSIBLE,
        },
    },
    core::{Error, GUID, HRESULT, PCWSTR, Ref, Result, implement},
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    },
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
    },
};

const NO_BIN: &str = "Windows has no Recycle Bin for that drive, so nothing was deleted.";
const TURNED_OFF: &str = "The Recycle Bin is turned off for that drive, so nothing was deleted.";
const TOO_BIG: &str =
    "The file is bigger than that drive's Recycle Bin can hold, so nothing was deleted.";

const BINS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket";
const POLICIES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";

/// Says why a file of this size can't go to the Recycle Bin, going by the bin's own settings.
/// Windows' answer while deleting isn't enough, because it says yes to a file over the limit.
pub fn check(path: &Path, size: u64) -> std::result::Result<(), String> {
    let folder = path.parent().unwrap_or(path);
    // The real folder, so a drive letter that stands for a folder leads to its own drive.
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
    let Some((root, volume)) = volume(&folder) else {
        return Err(NO_BIN.to_owned());
    };
    let policy = |name| {
        [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
            .into_iter()
            .find_map(|hive| number(hive, POLICIES, name))
    };
    let whole = drive_size(&root).unwrap_or(0);
    let bins: Vec<Bin> = std::iter::once(format!(r"{BINS}\Volume\{volume}"))
        .chain(moved_folders(&folder))
        .map(|key| Bin {
            off: number(HKEY_CURRENT_USER, &key, "NukeOnDelete").is_some_and(|off| off != 0),
            megabytes: number(HKEY_CURRENT_USER, &key, "MaxCapacity"),
        })
        .collect();
    let all_off = policy("NoRecycleFiles").is_some_and(|off| off != 0);
    refusal(size, whole, &bins, all_off, policy("RecycleBinSize")).map_or(Ok(()), Err)
}

/// What Windows keeps for one Recycle Bin: whether it is turned off, and how much it holds.
struct Bin {
    off: bool,
    megabytes: Option<u32>,
}

/// Why none of these bins may take the file, holding to the strictest. The first is the drive's
/// own.
fn refusal(
    size: u64,
    drive: u64,
    bins: &[Bin],
    all_off: bool,
    percent: Option<u32>,
) -> Option<String> {
    if all_off || bins.iter().any(|bin| bin.off) {
        return Some(TURNED_OFF.to_owned());
    }
    let limit = bins
        .iter()
        .filter_map(|bin| bin.megabytes)
        .map(|megabytes| u64::from(megabytes) << 20)
        .chain(percent.map(|percent| drive / 100 * u64::from(percent)))
        .min()
        // Where no limit is written down yet, a bin holds at least a twentieth of the drive.
        .unwrap_or(drive / 20);
    (size > limit).then(|| TOO_BIG.to_owned())
}

/// The root of the drive holding a folder, and the drive's `{...}` name in the bin's settings.
/// `None` for a network drive, which has none.
fn volume(folder: &Path) -> Option<(Vec<u16>, String)> {
    let name = super::wide(folder);
    let mut root = vec![0_u16; name.len() + 2];
    let mut volume = [0_u16; 64];
    // SAFETY: the names are nul-terminated, and each length given is its buffer's.
    let found = unsafe {
        GetVolumePathNameW(name.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
            && GetVolumeNameForVolumeMountPointW(
                root.as_ptr(),
                volume.as_mut_ptr(),
                volume.len() as u32,
            ) != 0
    };
    if !found {
        return None;
    }
    let volume = String::from_utf16_lossy(&volume);
    let id = volume.get(volume.find('{')?..=volume.find('}')?)?;
    Some((root, id.to_owned()))
}

/// How much of a drive this person may use, which is what Windows sizes the bin by.
fn drive_size(root: &[u16]) -> Option<u64> {
    let mut size = 0_u64;
    // SAFETY: the root is nul-terminated, and the size is a local.
    let read = unsafe {
        GetDiskFreeSpaceExW(
            root.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
        )
    };
    (read != 0).then_some(size)
}

/// Where the settings would be for a person's own folders holding this one, such as Videos,
/// which can have a bin of their own once moved elsewhere.
fn moved_folders(folder: &Path) -> impl Iterator<Item = String> {
    [
        FOLDERID_Desktop,
        FOLDERID_Documents,
        FOLDERID_Downloads,
        FOLDERID_Music,
        FOLDERID_Pictures,
        FOLDERID_Videos,
    ]
    .into_iter()
    .filter(|id| {
        known_folder(id)
            .and_then(|known| std::fs::canonicalize(known).ok())
            .is_some_and(|known| folder.starts_with(known))
    })
    .map(|id| format!(r"{BINS}\KnownFolder\{{{id:?}}}"))
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: Windows' text is copied before it is freed, which is left to the caller.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(text.0.cast()));
        path
    }
}

/// A number from the registry, or `None` where it isn't set.
fn number(hive: HKEY, key: &str, name: &str) -> Option<u32> {
    let (key, name) = (super::wide(Path::new(key)), super::wide(Path::new(name)));
    let mut value = 0_u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: the names are nul-terminated, and the size given is the value's.
    let result = unsafe {
        RegGetValueW(
            hive,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (result == 0).then_some(value)
}

/// Moves a file to the Recycle Bin, once [`check`] has found that it fits.
pub fn recycle(path: &Path) -> std::result::Result<(), String> {
    // SAFETY: COM is set up for this thread and taken down again only if that worked. The
    // window's thread already has it the way this needs. Where a thread has it the other way,
    // this fails and nothing is deleted.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|error| in_words(&error))?;
        let result = delete(path);
        CoUninitialize();
        result.map_err(|error| in_words(&error))
    }
}

/// # Safety
/// COM must be set up on this thread as a single-threaded apartment.
unsafe fn delete(path: &Path) -> Result<()> {
    let name = super::wide(path);
    let failure = Rc::new(Cell::new(HRESULT(0)));
    let sink: IFileOperationProgressSink = OnlyRecycle(failure.clone()).into();
    // SAFETY: the name is nul-terminated, and it and the sink live until the work is done.
    unsafe {
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        operation.SetOperationFlags(
            FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOFX_EARLYFAILURE
                | FOFX_RECYCLEONDELETE,
        )?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
        operation.DeleteItem(&item, &sink)?;
        let performed = operation.PerformOperations();
        failure.get().ok()?;
        performed?;
        if operation.GetAnyOperationsAborted()?.as_bool() {
            return Err(COPYENGINE_E_CANCELLED.into());
        }
    }
    Ok(())
}

fn in_words(error: &Error) -> String {
    match error.code() {
        COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => NO_BIN.to_owned(),
        COPYENGINE_E_RECYCLE_SIZE_TOO_BIG => TOO_BIG.to_owned(),
        COPYENGINE_E_RECYCLE_FORCE_NUKE => {
            "Windows deleted it without keeping it in the Recycle Bin.".to_owned()
        }
        COPYENGINE_E_SHARING_VIOLATION_SRC => "It is still in use.".to_owned(),
        code => format!("Windows gave error {:#010x}.", code.0),
    }
}

/// Refuses a delete that wouldn't go to the Recycle Bin, and keeps the first reason one failed.
#[implement(IFileOperationProgressSink)]
struct OnlyRecycle(Rc<Cell<HRESULT>>);

impl IFileOperationProgressSink_Impl for OnlyRecycle_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
        // Windows leaves this out where there is no bin, and an error here stops the delete.
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 != 0 {
            return Ok(());
        }
        self.0.set(COPYENGINE_E_RECYCLE_BIN_NOT_FOUND);
        Err(COPYENGINE_E_RECYCLE_BIN_NOT_FOUND.into())
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        result: HRESULT,
        kept: Ref<IShellItem>,
    ) -> Result<()> {
        if self.0.get().is_ok() {
            if result.is_err() {
                self.0.set(result);
            } else if kept.is_none() {
                // Windows names the file's new place in the bin, or nothing if it has none.
                self.0.set(COPYENGINE_E_RECYCLE_FORCE_NUKE);
            }
        }
        Ok(())
    }

    // Windows needs the rest to be there, but a delete has nothing to ask of them.

    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }

    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }

    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }

    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }

    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn bin(megabytes: Option<u32>) -> Bin {
        Bin {
            off: false,
            megabytes,
        }
    }

    #[test]
    fn a_file_must_fit_the_strictest_limit_of_a_bin_that_is_on() {
        let drive = 400 * GB;
        let says = |size, bins: &[Bin], percent| refusal(size, drive, bins, false, percent);
        let too_big = Some(TOO_BIG.to_owned());

        assert_eq!(says(GB, &[bin(Some(1024))], None), None, "exactly full");
        assert_eq!(says(GB + 1, &[bin(Some(1024))], None), too_big);
        assert_eq!(says(20 * GB, &[bin(None)], None), None, "a twentieth");
        assert_eq!(says(20 * GB + 1, &[bin(None)], None), too_big);
        let moved = [bin(Some(8192)), bin(Some(1024))];
        assert_eq!(says(2 * GB, &moved, None), too_big, "the folder's own bin");
        assert_eq!(says(5 * GB, &[bin(Some(8192))], Some(1)), too_big, "policy");
    }

    #[test]
    fn a_bin_that_is_turned_off_takes_nothing() {
        let off = Bin {
            off: true,
            megabytes: Some(1024),
        };
        let turned_off = Some(TURNED_OFF.to_owned());
        assert_eq!(refusal(1, GB, &[off], false, None), turned_off);
        assert_eq!(refusal(1, GB, &[bin(Some(1))], true, None), turned_off);
    }

    #[test]
    fn a_real_drives_limit_is_found_and_a_file_over_it_refused() {
        // Only asks. A file this big must never reach Windows' delete in a test, because older
        // things in the bin could be thrown out for it.
        let clip = std::env::temp_dir().join("long recording.mp4");
        assert_eq!(check(&clip, 7), Ok(()));
        assert_eq!(check(&clip, u64::MAX), Err(TOO_BIG.to_owned()));
    }
}
