//! The Recycle Bin. Windows keeps the undo record and asks before a permanent deletion.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_CANCELLED, HANDLE, HWND};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, PCWSTR};

use super::{apps, files};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Holds {
    pub things: u64,
    pub bytes: u64,
}

impl Holds {
    /// "3 things, 1.2 GB". Pure.
    pub fn said(&self) -> String {
        match self.things {
            0 => "Empty".into(),
            1 => format!("1 thing, {}", super::load::size(self.bytes)),
            n => format!("{n} things, {}", super::load::size(self.bytes)),
        }
    }
}

/// What is in it, on all drives. Can take a while: a worker thread.
pub fn holds() -> Option<Holds> {
    let mut q = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut q) }.ok()?;
    Some(Holds { things: q.i64NumItems.max(0) as u64, bytes: q.i64Size.max(0) as u64 })
}

// ------------------------------------------------------------------------------------------------------ putting files there

/// Whether a file may be put there from Hull: not a whole drive, and no app's own place in the Start menu (`apps`: those
/// folders), or the app would be gone from there. Pure.
fn may_go(path: &str, apps: &[PathBuf]) -> bool {
    let low = |p: &str| p.replace('/', "\\").trim_end_matches('\\').trim_start_matches(r"\\?\").to_lowercase();
    let p = low(path);
    let file = Path::new(path);
    file.is_absolute() && file.file_name().is_some() && !file.components().any(|c| c == std::path::Component::ParentDir)
        && !apps.iter().map(|a| low(&a.to_string_lossy())).any(|a| p == a || p.starts_with(&format!("{a}\\")))
}

/// Whether all of these may be put there.
fn takes(paths: &[String]) -> bool {
    let apps: Vec<PathBuf> = [&FOLDERID_StartMenu, &FOLDERID_CommonStartMenu].into_iter().filter_map(apps::known_folder).collect();
    apps.len() == 2 && !paths.is_empty() && paths.iter().all(|p| may_go(p, &apps))
}

/// How files go there, as when they are deleted in Explorer: it can undo that, and Windows asks before one is gone for good, on
/// a drive without a bin or when it is too large for it.
const HOW: FILEOPERATION_FLAGS = FILEOPERATION_FLAGS(FOFX_ADDUNDORECORD.0 | FOFX_RECYCLEONDELETE.0 | FOF_ALLOWUNDO.0 | FOF_WANTNUKEWARNING.0);

/// Puts files there, with Windows' own questions and progress. Waits until that is done: a thread of its own, with OLE ready.
pub fn put(paths: &[String]) -> Result<(), String> {
    if !takes(paths) {
        return Err("Only files and folders outside the Start menu can go here".into());
    }
    let d = files::object_of(paths).ok_or("they are not there any more")?;
    let all = || unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(HOW)?;
        op.DeleteItems(&d)?;
        op.PerformOperations()
    };
    or_cancelled(all())
}

/// Empties it on all drives, for good and without a question: Hull has asked. Waits: a thread of its own.
pub fn empty() -> Result<(), String> {
    or_cancelled(unsafe { SHEmptyRecycleBinW(None::<HWND>, PCWSTR::null(), SHERB_NOCONFIRMATION) })
}

/// Given up by the user is not an error.
fn or_cancelled(r: windows::core::Result<()>) -> Result<(), String> {
    // COPYENGINE_E_USER_CANCELLED.
    const GIVEN_UP: HRESULT = HRESULT(0x80270000_u32 as i32);
    match r {
        Err(e) if e.code() != GIVEN_UP && e.code() != ERROR_CANCELLED.to_hresult() => Err(e.message()),
        _ => Ok(()),
    }
}

// ------------------------------------------------------------------------------------------------------------ told of it

/// Listen to the shell folder across all drives, without keeping a handle open on a removable drive.
/// Each message has to be given back with `heard`.
pub fn watch(hwnd: HWND, msg: u32) -> u32 {
    unsafe {
        let Ok(pidl) = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None) else { return 0 };
        let entry = SHChangeNotifyEntry { pidl, fRecursive: true.into() };
        let id = SHChangeNotifyRegister(hwnd, SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery, SHCNE_ALLEVENTS.0 as i32, msg, 1, &entry);
        ILFree(Some(pidl));
        id
    }
}

/// What a message says lies in memory that Windows frees once it is given back. Only that something changed matters.
pub fn heard(change: usize, from: isize) {
    unsafe {
        let lock = SHChangeNotification_Lock(HANDLE(change as _), from as u32, None, None);
        if !lock.is_invalid() {
            let _ = SHChangeNotification_Unlock(HANDLE(lock.0));
        }
    }
}

pub fn stop(id: u32) {
    if id != 0 {
        unsafe { let _ = SHChangeNotifyDeregister(id); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_it_in_words() {
        let of = |things, bytes| Holds { things, bytes }.said();
        assert_eq!([of(0, 0), of(1, 640 << 10), of(12, 3435973836)], ["Empty", "1 thing, 640 KB", "12 things, 3.2 GB"]);
    }

    #[test]
    fn no_drive_and_no_app_goes_there() {
        let apps = [PathBuf::from(r"C:\ProgramData\Microsoft\Windows\Start Menu")];
        let may = |p: &str| may_go(p, &apps);
        assert!(may(r"C:\Users\me\Desktop\notes.txt") && may(r"E:\old") && may(r"\\server\share\a.txt"));
        assert!(may(r"C:\Users\me\Desktop\App.lnk"), "a shortcut somebody made is a file like any other");
        assert!(!may(r"C:\") && !may(r"\\server\share\"), "a whole drive");
        assert!(!may(r"c:\programdata\microsoft\windows\start menu\Programs\App.lnk") && !may(r"C:\ProgramData\Microsoft\Windows\Start Menu\"));
        assert!(may(r"C:\ProgramData\Microsoft\Windows\Start Menu.txt"));
        assert!(!may(r"relative") && !may(r"E:\a\..") && !may(r"\\?\C:\ProgramData\Microsoft\Windows\Start Menu\App.lnk"));
    }

    #[test]
    fn files_go_there_as_from_explorer() {
        // With a question before one is gone for good, and never with the answer given beforehand.
        assert!(HOW.contains(FOF_WANTNUKEWARNING) && HOW.contains(FOFX_RECYCLEONDELETE) && HOW.contains(FOFX_ADDUNDORECORD));
        assert!(!HOW.contains(FOF_NOCONFIRMATION) && !HOW.contains(FOF_SILENT) && !HOW.contains(FOF_NOERRORUI));
    }
}
