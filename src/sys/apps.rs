//! The launcher's data: every app in Windows' "All apps" (desktop shortcuts and Store apps alike), how well a name matches
//! what is typed, and starting what was picked. The user's files are in `find` and `index`.
//!
//! Apps: the virtual folder `FOLDERID_AppsFolder`, enumerated through `IShellItem`. Each item's parsing name is either a Store
//! app's AppUserModelID (`Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`), a path, or a path under a known folder written as
//! `{GUID}\rest`.
//!
//! Starting: a Store app through `IApplicationActivationManager` (works without Explorer; `shell:AppsFolder\...` does not,
//! as RustyFiles measured), everything else through `ShellExecuteEx` on the real file.

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoAllowSetForegroundWindow, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, HSTRING, PCWSTR};

use crate::util;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A Store app, by AppUserModelID.
    Packaged(String),
    /// A file or program, by path.
    Path(String),
    /// A desktop app as the shell names it (a path under a known folder, or another shell name).
    Shell(String),
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub target: Target,
    pub is_app: bool,
    /// For a desktop app: the program and arguments its Start-menu shortcut runs, so it can be started without the shell's
    /// namespace (which needs Explorer).
    pub link: Option<(String, String)>,
}

/// What a parsing name from the Apps folder stands for. Pure.
pub fn classify(parsing: &str) -> Target {
    if parsing.contains('!') && !parsing.contains('\\') {
        Target::Packaged(parsing.to_string())
    } else if parsing.len() > 2 && parsing.as_bytes()[1] == b':' {
        Target::Path(parsing.to_string())
    } else {
        Target::Shell(parsing.to_string())
    }
}

/// `{GUID}\rest` → (GUID, rest). Pure.
pub fn split_known_folder(s: &str) -> Option<(GUID, &str)> {
    let s = s.strip_prefix('{')?;
    let end = s.find('}')?;
    let guid = GUID::try_from(&s[..end]).ok()?;
    let rest = s[end + 1..].trim_start_matches('\\');
    Some((guid, rest))
}

/// Every app of "All apps". Run on a worker thread: it enumerates a shell folder (single-threaded apartment of its own).
pub fn list_apps() -> Vec<Entry> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let out = list_apps_inner().unwrap_or_else(|e| {
        crate::log!("apps: could not list the Apps folder: {e}");
        Vec::new()
    });
    if hr.is_ok() {
        unsafe { CoUninitialize() };
    }
    out
}

fn list_apps_inner() -> windows::core::Result<Vec<Entry>> {
    let mut out = Vec::new();
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut fetched = 0u32;
            let mut arr: [Option<IShellItem>; 1] = [None];
            if items.Next(&mut arr, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = arr[0].take() else { break };
            let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).map(|p| take(p)).unwrap_or_default();
            let parsing = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(|p| take(p)).unwrap_or_default();
            if name.is_empty() || parsing.is_empty() {
                continue;
            }
            let link = link_of(&item);
            out.push(Entry { name, target: classify(&parsing), is_app: true, link });
        }
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out.dedup_by(|a, b| a.name == b.name && a.target == b.target);
    Ok(out)
}

/// The shortcut target and arguments behind an "All apps" item, when it is a shortcut to an existing file.
fn link_of(item: &IShellItem) -> Option<(String, String)> {
    use windows::Win32::Storage::EnhancedStorage::{PKEY_Link_Arguments, PKEY_Link_TargetParsingPath};
    use windows::core::Interface;
    let item2: IShellItem2 = item.cast().ok()?;
    unsafe {
        let target = item2.GetString(&PKEY_Link_TargetParsingPath).ok().map(|p| take(p))?;
        if target.is_empty() || !Path::new(&target).exists() {
            return None;
        }
        let args = item2.GetString(&PKEY_Link_Arguments).ok().map(|p| take(p)).unwrap_or_default();
        Some((target, args))
    }
}

/// What a shortcut file starts (a program that is there, and its arguments).
pub fn shortcut(file: &Path) -> Option<(String, String)> {
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(&HSTRING::from(file), None) }.ok()?;
    link_of(&item)
}

unsafe fn take(p: windows::core::PWSTR) -> String {
    let s = unsafe { util::pwstr_to_string(p) };
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = take(p);
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

/// How well `name` matches `query` (lower-case). `None`: not at all. Higher is better. Pure.
pub fn score(name: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(1);
    }
    let n = name.to_lowercase();
    if n == query {
        return Some(1000);
    }
    if n.starts_with(query) {
        return Some(800 - n.len().min(300) as u32);
    }
    // Start of a word ("code" in "Visual Studio Code").
    if n.split([' ', '-', '_', '.']).any(|w| w.starts_with(query)) {
        return Some(600 - n.len().min(300) as u32);
    }
    if n.contains(query) {
        return Some(400 - n.len().min(300) as u32);
    }
    // Initials ("vsc").
    let initials: String = n.split([' ', '-', '_']).filter_map(|w| w.chars().next()).collect();
    if query.len() >= 2 && initials.starts_with(query) {
        return Some(300);
    }
    None
}

/// What parts the words of a name.
const PARTS: [char; 4] = [' ', '-', '_', '.'];

/// Fewer letters than this are never taken for a slip: nearly every word is one slip from three others.
const SLIP_FROM: usize = 4;

/// Whether `query` is worth a second look with `slip`. Pure.
pub fn may_slip(query: &str) -> bool {
    query.chars().filter(|c| c.is_alphabetic()).count() >= SLIP_FROM
}

/// How well `name` matches `query` (lower-case, `may_slip`) with one slip of the fingers in it: a wrong letter, one too many, one
/// missing, or two swapped. The first letter has to be right. Higher is better, at most 4; `None`: not with one slip. Only for
/// what `score` finds nothing in, and always below what it does find. Pure.
pub fn slip(name: &str, query: &str) -> Option<u32> {
    let first = query.chars().next()?;
    let starts = name.char_indices().filter(|(i, c)| c.to_lowercase().next() == Some(first) && name[..*i].chars().next_back().is_none_or(|b| PARTS.contains(&b)));
    starts
        .filter_map(|(i, _)| {
            let text = name[i..].to_lowercase();
            let rest = one_slip(&text, query)?;
            // The name's first word is better than a later one, and a whole word better than its beginning.
            Some(1 + 2 * (i == 0) as u32 + (rest.is_empty() || rest.starts_with(PARTS)) as u32)
        })
        .max()
}

/// What is left of `text` behind `query`, when it begins with that but for one slip after the first letter. Until the word is
/// whole, a letter that is right has to come after the slip, or "spo" and any letter would be Spotify. Pure.
fn one_slip<'a>(text: &'a str, query: &str) -> Option<&'a str> {
    fn after(s: &str) -> Option<(char, &str)> {
        let mut c = s.chars();
        c.next().map(|f| (f, c.as_str()))
    }
    // As far as they are the same. A slip before that is the same as one here ("exxcel": either x is the one too many).
    let same: usize = text.chars().zip(query.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let (t, q) = (&text[same..], &query[same..]);
    let (typed, q_rest) = after(q).filter(|_| same > 0)?;
    let ends = |s: &str| s.is_empty() || s.starts_with(PARTS);
    let sure = |rest: &'a str| (!q_rest.is_empty() || ends(rest)).then_some(rest);
    // One too many.
    if let Some(rest) = t.strip_prefix(q_rest).and_then(sure) {
        return Some(rest);
    }
    let (meant, t_rest) = after(t)?;
    // A wrong one, one missing, two swapped.
    t_rest.strip_prefix(q_rest).and_then(sure).or_else(|| t_rest.strip_prefix(q)).or_else(|| {
        let ((t2, t_rest), (q2, q_rest)) = (after(t_rest)?, after(q_rest)?);
        (t2 == typed && q2 == meant).then(|| t_rest.strip_prefix(q_rest)).flatten()
    })
}

/// The best `max` entries for `query`: apps rank above files at the same quality. (`find::search` goes through many.)
pub fn search<'a>(entries: &'a [Entry], query: &str, max: usize) -> Vec<&'a Entry> {
    let q = query.trim().to_lowercase();
    let mut hits: Vec<(u32, &Entry)> = entries
        .iter()
        .filter(|e| q.is_empty() == e.is_app || !q.is_empty())
        .filter_map(|e| score(&e.name, &q).map(|s| (s + if e.is_app { 150 } else { 0 }, e)))
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.len().cmp(&b.1.name.len())));
    hits.into_iter().take(max).map(|(_, e)| e).collect()
}

thread_local! {
    /// The program started last on this thread, while somebody wants to know it (see `watched`).
    static STARTED: std::cell::RefCell<Option<Option<OwnedHandle>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f`, which starts something, and says which program that was, where Windows tells.
pub fn watched<R>(f: impl FnOnce() -> R) -> (R, Option<OwnedHandle>) {
    STARTED.set(Some(None));
    let r = f();
    (r, STARTED.take().flatten())
}

fn execute(info: &mut SHELLEXECUTEINFOW) -> windows::core::Result<()> {
    let watched = STARTED.with_borrow(Option::is_some);
    if watched {
        info.fMask |= SEE_MASK_NOCLOSEPROCESS;
    }
    unsafe { ShellExecuteExW(info)? };
    if watched && !info.hProcess.is_invalid() {
        STARTED.set(Some(Some(unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) })));
    }
    Ok(())
}

/// Starts an entry: through its shortcut's program when known (works with or without Explorer), else by its target.
pub fn launch_entry(e: &Entry) -> Result<(), String> {
    if let (Target::Shell(_), Some((program, args))) = (&e.target, &e.link) {
        return run_program(program, args);
    }
    launch(&e.target)
}

pub fn run_program(program: &str, args: &str) -> Result<(), String> {
    run_as(program, args, false)
}

/// Starts a program; `admin`: Windows asks whether it may make changes to the PC first.
pub fn run_as(program: &str, args: &str, admin: bool) -> Result<(), String> {
    run_in(program, args, "", admin)
}

/// The same in the folder `dir` (none: the program's own).
pub fn run_in(program: &str, args: &str, dir: &str, admin: bool) -> Result<(), String> {
    let verb = HSTRING::from("runas");
    let p = HSTRING::from(program);
    let a = HSTRING::from(args);
    let own = || Path::new(program).parent().map(|d| HSTRING::from(d.as_os_str())).unwrap_or_default();
    let dir = if dir.is_empty() { own() } else { HSTRING::from(dir) };
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpFile: PCWSTR(p.as_ptr()),
        lpVerb: if admin { PCWSTR(verb.as_ptr()) } else { PCWSTR::null() },
        lpParameters: if args.is_empty() { PCWSTR::null() } else { PCWSTR(a.as_ptr()) },
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    execute(&mut info).map_err(|e| format!("could not start {program}: {e}"))
}

/// Starts a target. Returns a short error text when Windows refused.
pub fn launch(target: &Target) -> Result<(), String> {
    match target {
        Target::Packaged(aumid) => activate_packaged(aumid),
        Target::Path(p) => shell_execute(p, None),
        Target::Shell(s) => {
            // A path under a known folder: turn it into the real path, so no part of Explorer is needed.
            if let Some((guid, rest)) = split_known_folder(s) {
                if let Some(base) = known_folder(&guid) {
                    let full = base.join(rest);
                    return shell_execute(&full.to_string_lossy(), None);
                }
            }
            // Anything else the shell names (needs the shell's namespace; works beside Explorer).
            shell_execute(&format!("shell:AppsFolder\\{s}"), None)
        }
    }
}

pub fn activate_packaged(aumid: &str) -> Result<(), String> {
    activate_with(aumid, "")
}

/// Starts a Store app with what one of its own shortcuts tells it.
pub fn activate_with(aumid: &str, args: &str) -> Result<(), String> {
    unsafe {
        let mgr: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
            .map_err(|e| format!("activation manager: {e}"))?;
        // It is another process, so it may bring the app to the front only when told so: else the app opens behind the
        // window in use.
        let _ = CoAllowSetForegroundWindow(&mgr, None);
        mgr.ActivateApplication(&HSTRING::from(aumid), &HSTRING::from(args), AO_NONE)
            .map(|_| ())
            .map_err(|e| format!("could not start {aumid}: {e}"))
    }
}

/// `ShellExecuteEx` "open" on a path or URI, with an optional verb.
pub fn shell_execute(file: &str, verb: Option<&str>) -> Result<(), String> {
    let f = HSTRING::from(file);
    let v = verb.map(HSTRING::from);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpFile: PCWSTR(f.as_ptr()),
        lpVerb: v.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    execute(&mut info).map_err(|e| format!("could not open {file}: {e}"))
}

/// Opens a Settings page (`ms-settings:...`) or any URI.
pub fn open_uri(uri: &str) -> Result<(), String> {
    shell_execute(uri, None)
}

/// Opens a file as a double click in Explorer does: Windows itself asks about one from the internet, and says what is wrong.
pub fn open_file(path: &str) -> Result<(), String> {
    let f = HSTRING::from(path);
    let mut info = SHELLEXECUTEINFOW { cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOASYNC, lpFile: PCWSTR(f.as_ptr()), nShow: SW_SHOWNORMAL.0, ..Default::default() };
    // What is logged of it does not say which file.
    unsafe { ShellExecuteExW(&mut info).map_err(|e| format!("could not open it: {e}")) }
}

/// Shows a file in its folder, marked.
pub fn show_file(path: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::{ILFree, SHOpenFolderAndSelectItems, SHParseDisplayName};
    unsafe {
        let mut id = std::ptr::null_mut();
        let shown = SHParseDisplayName(&HSTRING::from(path), None, &mut id, 0, None).and_then(|_| SHOpenFolderAndSelectItems(id, None, 0));
        ILFree(Some(id));
        shown.map_err(|e| format!("could not show it: {e}"))
    }
}

/// The user's file manager: the default handler of folders (Explorer, or RustyFiles when it is the default).
pub fn open_file_manager() {
    if let Some(home) = known_folder(&FOLDERID_Profile) {
        let _ = shell_execute(&home.to_string_lossy(), None);
    } else {
        let _ = shell_execute("explorer.exe", None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_parsing_names() {
        assert_eq!(classify("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), Target::Packaged("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into()));
        assert_eq!(classify("C:\\Program Files\\x.exe"), Target::Path("C:\\Program Files\\x.exe".into()));
        assert!(matches!(classify("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\cmd.exe"), Target::Shell(_)));
    }

    #[test]
    fn splits_known_folder_paths() {
        let (g, rest) = split_known_folder("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\cmd.exe").unwrap();
        assert_eq!(g, FOLDERID_System);
        assert_eq!(rest, "cmd.exe");
        assert!(split_known_folder("Microsoft.Foo!App").is_none());
    }

    #[test]
    fn scores_rank_sensibly() {
        assert!(score("Code", "code") > score("Visual Studio Code", "code"));
        assert!(score("Visual Studio Code", "code") > score("Barcode Reader", "code"));
        assert!(score("Visual Studio Code", "vsc").is_some());
        assert!(score("Paint", "xyz").is_none());
    }

    #[test]
    fn one_slip_is_forgiven() {
        // One missing, one too many, a wrong one, two swapped; and while it is still being typed.
        for (q, name) in [("exel", "Excel"), ("spotfy", "Spotify"), ("exxcel", "Excel"), ("spotofy", "Spotify"), ("chorme", "Google Chrome"), ("chorm", "Chrome"), ("chor", "Chrome"), ("paintt", "Paint"), ("excek", "Excel"), ("visual stduio", "Visual Studio Code"), ("note pad", "Notepad"), ("übresicht", "Übersicht")] {
            assert!(score(name, q).is_none() && may_slip(q), "{q}");
            assert!(slip(name, q).is_some(), "{q} is {name}");
        }
        // Another first letter, two slips, a beginning whose last letter is the slip, and a part within a word.
        for (q, name) in [("rxcel", "Excel"), ("hcrome", "Chrome"), ("chomre", "Chromium"), ("spox", "Spotify"), ("exlec", "Excel"), ("studioxy", "Studio"), ("hrone", "Chrome")] {
            assert!(slip(name, q).is_none(), "{q} is not {name}");
        }
        // Nothing for few letters, and no other number than the one that was typed.
        assert!(!may_slip("exl") && !may_slip("2021") && !may_slip("vs 2021"));
        // The whole word before a beginning, the first word before a later one.
        assert!(slip("Excel", "exel") > slip("Excelsior", "exel") && slip("Excelsior", "exel") > slip("Microsoft Excel", "exel"));
    }

    #[test]
    fn apps_rank_above_files() {
        let entries = vec![
            Entry { name: "notes.txt".into(), target: Target::Path("C:\\notes.txt".into()), is_app: false, link: None },
            Entry { name: "Notepad".into(), target: Target::Path("C:\\notepad.exe".into()), is_app: true, link: None },
        ];
        let r = search(&entries, "no", 5);
        assert_eq!(r[0].name, "Notepad");
    }
}

/// The clipboard's text, if it holds any.
pub fn clipboard_text() -> Option<String> {
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(None).ok()?;
        let mut s = None;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT) {
            let g = windows::Win32::Foundation::HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 && n < 4096 {
                    n += 1;
                }
                s = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        s
    }
}
