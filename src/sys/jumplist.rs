//! What an app itself offers on Windows' taskbar: its jump list.
//!
//! Two sources, as Windows has them:
//! - the list the app made (`ICustomDestinationList`): the file `<number>.customDestinations-ms` in the folder
//!   `Recent\CustomDestinations`, groups of shortcuts one after the other. Windows has no call to read another app's, and the
//!   file's form is not documented (see docs/RESEARCH.md). The number is a CRC-64 of the app's ID.
//! - the files opened with it, last or most often, which Windows keeps itself: `IApplicationDocumentLists`, for an app that
//!   asks for them in its list, and for one that has no list.
//!
//! It is only ever read.

use std::path::PathBuf;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_IsDestListSeparator, PKEY_Link_Arguments, PKEY_Title};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistStream, IStream};
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::*;
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};

use super::picture::Picture;
use crate::util;

/// One thing an app offers.
#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub what: What,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// A shortcut of the app's own, as it was in the file: with its program, arguments and folder.
    Link(Vec<u8>),
    /// A file or folder, as the shell names it.
    File(String),
}

/// Items under a heading: places and files, or things the app does (a private window).
#[derive(Clone, Debug)]
pub struct Group {
    pub head: String,
    pub items: Vec<Item>,
}

/// A group as the file has it.
#[derive(Debug, PartialEq)]
enum Raw<'a> {
    /// The app's own heading and its shortcuts.
    Named(String, Vec<&'a [u8]>),
    /// Files opened most often (1) or last (2).
    Known(u32),
    Tasks(Vec<&'a [u8]>),
}

/// Little by little through the bytes of a file.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u16(&mut self) -> Option<usize> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// `{00021401-0000-0000-C000-000000000046}`, a shortcut, as files have it.
const SHORTCUT: [u8; 16] = [0x01, 0x14, 0x02, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
/// What ends each group.
const GROUP_END: u32 = 0xBABF_FBAB;

/// How long the shortcut at the beginning of `b` is ([MS-SHLLINK]: a header, then the parts its flags name, then blocks up to
/// an empty one). Pure.
fn link_len(b: &[u8]) -> Option<usize> {
    let mut r = Bytes(b);
    let head = r.take(0x4C)?;
    if head[..4] != [0x4C, 0, 0, 0] || head[4..20] != SHORTCUT {
        return None;
    }
    let flags = u32::from_le_bytes([head[20], head[21], head[22], head[23]]);
    if flags & 1 != 0 {
        let n = r.u16()?;
        r.take(n)?;
    }
    if flags & 2 != 0 {
        let n = r.u32()? as usize;
        r.take(n.checked_sub(4)?)?;
    }
    // Name, relative path, folder, arguments, icon.
    for _ in (2..7).filter(|bit| flags & (1 << bit) != 0) {
        let n = r.u16()?;
        r.take(if flags & 0x80 != 0 { n * 2 } else { n })?;
    }
    loop {
        let n = r.u32()? as usize;
        if n < 4 {
            return Some(b.len() - r.0.len());
        }
        r.take(n - 4)?;
    }
}

/// The groups of an app's own list, in its order. None: no such file, or a form Hull does not know. Pure.
fn groups(b: &[u8]) -> Option<Vec<Raw<'_>>> {
    fn links<'a>(r: &mut Bytes<'a>) -> Option<Vec<&'a [u8]>> {
        let n = r.u32()?;
        let mut v = Vec::new();
        for _ in 0..n {
            if r.take(16)? != SHORTCUT {
                return None;
            }
            let len = link_len(r.0)?;
            v.push(r.take(len)?);
        }
        Some(v)
    }
    let mut r = Bytes(b);
    let (version, n, _) = (r.u32()?, r.u32()?, r.u32()?);
    if version != 2 {
        return None;
    }
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(match r.u32()? {
            0 => {
                let n = r.u16()?;
                let name: Vec<u16> = r.take(n * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                Raw::Named(util::from_wide(&name), links(&mut r)?)
            }
            1 => Raw::Known(r.u32()?),
            2 => Raw::Tasks(links(&mut r)?),
            _ => return None,
        });
        if r.u32()? != GROUP_END {
            return None;
        }
    }
    Some(out)
}

/// The name of the file an app's list is in: a CRC-64 of its ID in capitals. Pure.
fn file_of(app_id: &str) -> String {
    let crc = app_id.to_uppercase().encode_utf16().flat_map(u16::to_le_bytes).fold(u64::MAX, |crc, b| {
        (0..8).fold(crc ^ b as u64, |c, _| if c & 1 != 0 { (c >> 1) ^ 0x92C6_4265_D321_39A4 } else { c >> 1 })
    });
    format!("{crc:x}.customDestinations-ms")
}

/// How many of each group show, `most` in all: what the app does gets two places, so that a private window is there beside
/// many recent pages; its places and files get the rest, and what one leaves the other has. Pure.
fn share(groups: &[(bool, usize)], most: usize) -> Vec<usize> {
    let all = |tasks: bool| groups.iter().filter(|g| g.0 == tasks).map(|g| g.1).sum::<usize>();
    let tasks = all(true).min(2.max(most.saturating_sub(all(false)))).min(most);
    let mut left = [most - tasks, tasks];
    groups
        .iter()
        .map(|(t, n)| {
            let k = (*n).min(left[*t as usize]);
            left[*t as usize] -= k;
            k
        })
        .collect()
}

/// A program's ID when it has none of its own: its path, with the folder Windows knows by a number named by that.
pub fn id_of_program(exe: &str) -> String {
    let known = [FOLDERID_System, FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86, FOLDERID_Windows];
    let places = known.iter().filter_map(|id| Some((format!("{{{id:?}}}"), super::apps::known_folder(id)?.to_string_lossy().into_owned())));
    under(exe, places).unwrap_or_else(|| exe.to_string())
}

/// `exe` with the first of these folders (its name, its path) it lies in named. Pure.
fn under(exe: &str, mut places: impl Iterator<Item = (String, String)>) -> Option<String> {
    places.find_map(|(name, path)| {
        let rest = exe.get(path.len()..).filter(|r| r.starts_with('\\'))?;
        exe[..path.len()].eq_ignore_ascii_case(&path).then(|| format!("{name}{rest}"))
    })
}

/// Whether Windows keeps recent files and may show them (Settings > Personalisation > Start, or a rule of the PC's).
fn keeps_recent() -> bool {
    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    let dword = |root: HKEY, key: &str, name: &str| {
        let (mut v, mut n) = (0u32, 4u32);
        let ok = unsafe { RegGetValueW(root, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut n)) }.is_ok();
        ok.then_some(v)
    };
    const RULES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    dword(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "Start_TrackDocs") != Some(0)
        && [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].iter().all(|r| dword(*r, RULES, "NoRecentDocsHistory").unwrap_or(0) == 0)
}

/// The list of an app that goes by any of `ids` (the first that has one), with at most `most` items, as Windows orders it:
/// what the app does comes last. Empty: it has none. The pictures are still to be fetched (`picture`), which can take far
/// longer. On a worker thread, with COM (a single-threaded apartment) ready.
pub fn read(ids: &[String], most: usize) -> Vec<Group> {
    let recent = keeps_recent();
    for id in ids {
        let file = folder().and_then(|f| std::fs::read(f.join(file_of(id))).ok()).unwrap_or_default();
        let raw = groups(&file).unwrap_or_default();
        let mut found = Vec::new();
        for g in &raw {
            match g {
                // What is told not to be kept counts for the app's own headings too: it cannot be seen what they are.
                Raw::Named(head, l) if recent => found.push((said(head), false, l.iter().filter_map(|l| link(l)).collect())),
                Raw::Known(k @ (1 | 2)) if recent => found.push(documents(id, *k)),
                Raw::Tasks(l) => found.push(("Tasks".to_string(), true, l.iter().filter_map(|l| link(l)).collect())),
                _ => {}
            }
        }
        // Without a list of its own, an app has its recent files.
        if raw.is_empty() && recent {
            found.push(documents(id, 2));
        }
        found.sort_by_key(|g| g.1);
        let n = share(&found.iter().map(|g| (g.1, g.2.len())).collect::<Vec<(bool, usize)>>(), most);
        let out: Vec<Group> = found
            .into_iter()
            .zip(n)
            .filter(|(_, n)| *n > 0)
            .map(|((head, _, items), n)| Group { head, items: items.into_iter().take(n).collect() })
            .collect();
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

/// A heading, whether the items are tasks, and the items.
type Found = (String, bool, Vec<Item>);

fn folder() -> Option<PathBuf> {
    super::apps::known_folder(&FOLDERID_Recent).map(|f| f.join("CustomDestinations"))
}

/// The files opened with an app most often (1) or last (2).
fn documents(id: &str, known: u32) -> Found {
    let items = || unsafe {
        let lists: IApplicationDocumentLists = CoCreateInstance(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER)?;
        lists.SetAppID(&HSTRING::from(id))?;
        let all: IObjectArray = lists.GetList(if known == 1 { ADLT_FREQUENT } else { ADLT_RECENT }, 12)?;
        (0..all.GetCount()?).map(|i| all.GetAt::<windows::core::IUnknown>(i)).collect::<windows::core::Result<Vec<_>>>()
    };
    let items = items().unwrap_or_default().into_iter().filter_map(|i| {
        let i: IShellItem = i.cast().ok()?;
        let name = |how| unsafe { i.GetDisplayName(how) }.ok().map(take).filter(|s| !s.is_empty());
        Some(Item { name: name(SIGDN_NORMALDISPLAY)?, what: What::File(name(SIGDN_DESKTOPABSOLUTEPARSING)?) })
    });
    (if known == 1 { "Frequent" } else { "Recent" }.into(), false, items.collect())
}

fn take(p: PWSTR) -> String {
    unsafe {
        let s = util::pwstr_to_string(p);
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Words an app wrote, or those its program has under a number (`@shell32.dll,-1`).
fn said(s: &str) -> String {
    if !s.starts_with('@') && !s.starts_with("ms-resource:") {
        return s.to_string();
    }
    let mut b = [0u16; 512];
    match unsafe { SHLoadIndirectString(&HSTRING::from(s), &mut b, None) } {
        Ok(()) => util::from_wide(&b),
        Err(_) => String::new(),
    }
}

fn load(bytes: &[u8]) -> Option<IShellLinkW> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let s: IStream = SHCreateMemStream(Some(bytes))?;
        l.cast::<IPersistStream>().ok()?.Load(&s).ok()?;
        Some(l)
    }
}

/// One of an app's shortcuts. None for a line between two, and for one without a name.
fn link(bytes: &[u8]) -> Option<Item> {
    let l = load(bytes)?;
    let text = |key: &PROPERTYKEY| text(&l, key);
    if text(&PKEY_AppUserModel_IsDestListSeparator).is_some_and(|s| s != "0") {
        return None;
    }
    let described = || {
        let mut b = [0u16; 512];
        unsafe { l.GetDescription(&mut b) }.ok().map(|_| util::from_wide(&b)).filter(|s| !s.is_empty())
    };
    let name = text(&PKEY_Title).or_else(described).map(|s| said(&s)).filter(|s| !s.is_empty())?;
    Some(Item { name, what: What::Link(bytes.to_vec()) })
}

fn text(l: &IShellLinkW, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let v = l.cast::<IPropertyStore>().ok()?.GetValue(key).ok()?;
        windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc(&v).ok().map(take).filter(|s| !s.is_empty())
    }
}

/// What a shortcut starts: a program's path, or a Store app's ID.
fn target(l: &IShellLinkW) -> Option<String> {
    let mut b = [0u16; 1024];
    unsafe { l.GetPath(&mut b, std::ptr::null_mut(), 0) }.ok()?;
    Some(util::from_wide(&b)).filter(|s| !s.is_empty())
}

/// An item's picture: the one the app gave it, else its program's or file's.
pub fn picture(what: &What) -> Option<Picture> {
    const SIZE: i32 = 48;
    let of = |p: &str| super::tasks::file_picture(&if super::apps::classify(p) == super::apps::Target::Packaged(p.into()) { format!("shell:AppsFolder\\{p}") } else { p.to_string() }, SIZE);
    match what {
        What::File(f) => of(f),
        What::Link(b) => {
            let l = load(b)?;
            given(&l, SIZE).or_else(|| of(&target(&l)?))
        }
    }
}

/// The icon a shortcut names.
fn given(l: &IShellLinkW, size: i32) -> Option<Picture> {
    let (mut b, mut at) = ([0u16; 1024], 0);
    unsafe { l.GetIconLocation(&mut b, &mut at) }.ok()?;
    if b[0] == 0 {
        return None;
    }
    let mut file = [0u16; 1024];
    unsafe {
        windows::Win32::System::Environment::ExpandEnvironmentStringsW(PCWSTR(b.as_ptr()), Some(&mut file));
        let mut icon = windows::Win32::UI::WindowsAndMessaging::HICON::default();
        let _ = SHDefExtractIconW(PCWSTR(file.as_ptr()), at, 0, Some(&mut icon), None, size as u32);
        (!icon.is_invalid()).then(|| Picture::icon(icon))
    }
}

/// What a shortcut starts, with which arguments, in which folder.
fn told(l: &IShellLinkW) -> Option<(String, String, String)> {
    let mut b = [0u16; 1024];
    let dir = unsafe { l.GetWorkingDirectory(&mut b) }.map(|_| util::from_wide(&b)).unwrap_or_default();
    // Said whole: `GetArguments` cuts long ones short.
    Some((target(l)?, text(l, &PKEY_Link_Arguments).unwrap_or_default(), dir))
}

/// Starts one of an app's items: its shortcut, with its own arguments and folder; a file in the app it was listed for (`exe`
/// or, for a Store app, `app_id`). What goes wrong is said without the file's name. The thread needs COM, in a
/// single-threaded apartment.
pub fn start(what: &What, exe: Option<&str>, app_id: Option<&str>) -> Result<(), String> {
    match what {
        What::Link(bytes) => {
            let (program, args, dir) = load(bytes).as_ref().and_then(told).ok_or("the shortcut says no program")?;
            match super::apps::classify(&program) {
                super::apps::Target::Packaged(id) => super::apps::activate_with(&id, &args),
                _ => super::apps::run_in(&program, &args, &dir, false),
            }
        }
        What::File(f) => match (exe, app_id) {
            (Some(exe), _) => super::apps::run_program(exe, &format!("\"{f}\"")),
            (_, Some(id)) => in_store_app(f, id).or_else(|_| shown(f)),
            _ => shown(f),
        },
    }
}

/// Opens a file in the program Windows has for it.
fn shown(file: &str) -> Result<(), String> {
    super::apps::shell_execute(file, None).map_err(|_| "the file could not be opened".into())
}

fn in_store_app(file: &str, app_id: &str) -> Result<(), String> {
    use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoAllowSetForegroundWindow};
    let go = || unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)?;
        let apps: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
        let _ = CoAllowSetForegroundWindow(&apps, None);
        apps.ActivateForFile(&HSTRING::from(app_id), &items, windows::core::w!("open"))
    };
    go().map(|_| ()).map_err(|e: windows::core::Error| format!("the file could not be opened: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shortcut with these flags, and what comes after its header.
    fn shortcut(flags: u32, rest: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 0x4C];
        b[0] = 0x4C;
        b[4..20].copy_from_slice(&SHORTCUT);
        b[20..24].copy_from_slice(&flags.to_le_bytes());
        b.extend(rest);
        b
    }

    fn group(kind: u32, head: &str, links: &[Vec<u8>]) -> Vec<u8> {
        let mut b = kind.to_le_bytes().to_vec();
        if kind == 0 {
            b.extend((head.encode_utf16().count() as u16).to_le_bytes());
            b.extend(head.encode_utf16().flat_map(u16::to_le_bytes));
        }
        b.extend((links.len() as u32).to_le_bytes());
        for l in links {
            b.extend(SHORTCUT);
            b.extend(l);
        }
        b.extend(GROUP_END.to_le_bytes());
        b
    }

    fn file(groups: &[Vec<u8>]) -> Vec<u8> {
        let mut b = [2u32, groups.len() as u32, 0].iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        groups.iter().for_each(|g| b.extend(g));
        b
    }

    #[test]
    fn a_list_is_found_by_the_apps_id() {
        // As Windows names them; the capitals do not matter.
        assert_eq!(file_of("Microsoft.Windows.Explorer"), "f01b4d95cf55d32a.customDestinations-ms");
        assert_eq!(file_of("chrome"), "5d696d521de238c3.customDestinations-ms");
        assert_eq!(file_of("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"), "a61657a5e5dfbdc.customDestinations-ms", "no zero in front");
    }

    #[test]
    fn a_program_without_an_id_goes_by_its_path() {
        let places = || [("{SYS}".to_string(), r"C:\Windows\System32".to_string()), ("{WIN}".into(), r"C:\Windows".into())].into_iter();
        assert_eq!(under(r"c:\windows\system32\cmd.exe", places()).as_deref(), Some(r"{SYS}\cmd.exe"));
        assert_eq!(under(r"C:\Windows\explorer.exe", places()).as_deref(), Some(r"{WIN}\explorer.exe"));
        assert_eq!(under(r"C:\WindowsOld\a.exe", places()), None);
        assert_eq!(under("C:", places()), None);
    }

    #[test]
    fn a_shortcuts_end_is_where_its_parts_end() {
        // Nothing but the header and the empty last block.
        assert_eq!(link_len(&shortcut(0, &[0; 4])), Some(0x50));
        // An ID list of 3, a place of 6, arguments of two letters in UTF-16, a block of 8, the last; and what follows.
        let rest = [&[3, 0, 9, 9, 9][..], &[6, 0, 0, 0, 7, 7], &[2, 0, b'-', 0, b'n', 0], &[8, 0, 0, 0, 1, 1, 1, 1], &[0; 4], &[0xAB; 9]].concat();
        assert_eq!(link_len(&shortcut(1 | 2 | 1 << 5 | 0x80, &rest)), Some(0x4C + rest.len() - 9));
        // Cut short anywhere, or something else: none, and no panic.
        let whole = shortcut(1 | 2 | 1 << 5 | 0x80, &rest[..rest.len() - 9]);
        assert!((0..whole.len()).all(|n| link_len(&whole[..n]).is_none()));
        assert_eq!(link_len(&[0x4C; 200]), None);
    }

    #[test]
    fn a_list_is_read_group_by_group() {
        let (a, b) = (shortcut(0, &[0; 4]), shortcut(1, &[1, 0, 5, 0, 0, 0, 0]));
        let known = [1u32.to_le_bytes(), 2u32.to_le_bytes(), GROUP_END.to_le_bytes()].concat();
        let f = file(&[group(0, "Recent Folders", &[a.clone(), b.clone()]), known, group(2, "", &[b.clone()])]);
        assert_eq!(groups(&f), Some(vec![Raw::Named("Recent Folders".into(), vec![&a[..], &b[..]]), Raw::Known(2), Raw::Tasks(vec![&b[..]])]));
        assert!((0..f.len()).all(|n| groups(&f[..n]).is_none()), "one that is cut short");
        let mut other = f.clone();
        other[0] = 3;
        assert_eq!(groups(&other), None, "a form Hull does not know");
        assert_eq!(groups(&file(&[])), Some(vec![]));
    }

    #[test]
    fn five_at_most_and_a_private_window_among_them() {
        assert_eq!(share(&[(false, 10), (false, 4), (true, 3)], 5), [3, 0, 2], "a browser");
        assert_eq!(share(&[(false, 1), (false, 1), (true, 9)], 5), [1, 1, 3], "room that is left");
        assert_eq!(share(&[(true, 1), (false, 9)], 5), [1, 4]);
        assert_eq!(share(&[(true, 9)], 5), [5]);
        assert_eq!(share(&[(false, 9)], 5), [5]);
        assert_eq!(share(&[], 5), [0; 0]);
    }

    #[test]
    fn a_shortcut_keeps_its_arguments_and_folder() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        // One Windows wrote, with arguments longer than `GetArguments` says.
        let (exe, args) = (std::env::current_exe().unwrap().to_string_lossy().into_owned(), format!("--folder \"{}\"", "x".repeat(1500)));
        let bytes = unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            l.SetPath(&HSTRING::from(&exe)).unwrap();
            l.SetArguments(&HSTRING::from(&args)).unwrap();
            l.SetWorkingDirectory(windows::core::w!("C:\\")).unwrap();
            l.SetDescription(windows::core::w!("Private window")).unwrap();
            let s: IStream = SHCreateMemStream(None).unwrap();
            l.cast::<IPersistStream>().unwrap().Save(&s, true).unwrap();
            let mut n = 0u64;
            s.Seek(0, windows::Win32::System::Com::STREAM_SEEK_END, Some(&mut n)).unwrap();
            s.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None).unwrap();
            let mut b = vec![0u8; n as usize];
            s.Read(b.as_mut_ptr() as *mut _, n as u32, None).ok().unwrap();
            b
        };
        assert_eq!(link_len(&bytes), Some(bytes.len()), "its end is found");
        let f = file(&[group(2, "", &[bytes.clone(), bytes.clone()])]);
        let g = groups(&f).unwrap();
        let [Raw::Tasks(l)] = &g[..] else { panic!() };
        let item = link(l[1]).unwrap();
        assert_eq!((item.name.as_str(), &item.what), ("Private window", &What::Link(bytes.clone())));
        let (program, said, dir) = told(&load(&bytes).unwrap()).unwrap();
        assert!(program.eq_ignore_ascii_case(&exe) && said == args && dir == r"C:\", "{program} {dir} {}", said.len());
        assert!(picture(&item.what).is_some());
    }
}
