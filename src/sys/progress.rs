//! How far a program's work is (a copy, a download), as it tells the taskbar.
//!
//! `ITaskbarList3` sends that to the window the first `Shell_TrayWnd` names as its list of tasks (see `lend_task_list` in
//! `tray`). Hull names one of its own, if the settings say so, notes the progress that comes by, and passes all on to
//! Explorer's: badges, buttons and progress are there when Explorer's taskbar is back.
//!
//! Most of it goes on as it came. Texts, buttons and pictures lie in memory made for the process of the window they were sent
//! to, which is Hull, and the message has an atom whose name says where. They are made again for Explorer, as the program would
//! have (docs/RESEARCH.md has the form of it).
//!
//! The window has a thread of its own, so that no program waits for what Hull draws.

use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{LazyLock, Mutex};

use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::{GlobalAddAtomW, GlobalDeleteAtom, GlobalGetAtomNameW};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_DUP_HANDLE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::util;

const VALUE: u32 = WM_USER + 64;
const STATE: u32 = WM_USER + 65;
/// Messages with an atom: buttons added and changed, their pictures, the tip, the part of the window a preview shows, and what
/// a badge means.
const NAMED: [u32; 6] = [WM_USER + 76, WM_USER + 77, WM_USER + 78, WM_USER + 80, WM_USER + 81, WM_USER + 85];
/// The rest a program may send: active tab, full screen, tabs (four), the badge.
const PLAIN: [u32; 7] = [WM_USER + 50, WM_USER + 60, WM_USER + 67, WM_USER + 68, WM_USER + 71, WM_USER + 72, WM_USER + 79];

/// How long Explorer has for an answer while it still reacts.
const WAIT: u32 = 3000;

/// From the least to the most urgent: of an app's windows, the most urgent one shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    /// It works, and does not say how long.
    Unknown,
    Going,
    Paused,
    Failed,
}

/// `part`: how much is done, 0 to 1, if it was said.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub how: How,
    pub part: Option<f32>,
}

impl Progress {
    /// What one sees of it: a line of a tile's length has no more steps than this.
    fn seen(&self) -> (How, Option<i32>) {
        (self.how, self.part.map(|p| (p * 100.0).round() as i32))
    }
}

/// What a window's progress is after this message. Pure.
fn after(was: Option<Progress>, msg: u32, l: isize) -> Option<Progress> {
    let part = was.and_then(|w| w.part);
    let be = |how, part| Some(Progress { how, part });
    match (msg, l) {
        (VALUE, l) => {
            // A value alone begins it, and leaves a pause or a failure what it is.
            let how = was.map(|w| w.how).filter(|h| *h >= How::Going).unwrap_or(How::Going);
            be(how, Some((l as f32 / 65535.0).clamp(0.0, 1.0)))
        }
        (STATE, 0) => None,
        (STATE, l) if l & 4 != 0 => be(How::Failed, part),
        (STATE, l) if l & 8 != 0 => be(How::Paused, part),
        (STATE, l) if l & 2 != 0 => be(How::Going, part),
        (STATE, _) => be(How::Unknown, None),
        _ => was,
    }
}

/// What a tile with these windows shows: the most urgent, and of several alike the one that has longest to go. Pure.
fn together(all: impl Iterator<Item = Progress>) -> Option<Progress> {
    all.reduce(|a, b| match a.how.cmp(&b.how) {
        std::cmp::Ordering::Greater => a,
        std::cmp::Ordering::Less => b,
        std::cmp::Ordering::Equal => if b.part.unwrap_or(0.0) < a.part.unwrap_or(0.0) { b } else { a },
    })
}

/// By window.
static NOTED: LazyLock<Mutex<HashMap<isize, Progress>>> = LazyLock::new(Default::default);
/// Hull's list of tasks, while there is one, and Explorer's.
static OURS: AtomicIsize = AtomicIsize::new(0);
static EXPLORERS: AtomicIsize = AtomicIsize::new(0);
static WANTED: AtomicBool = AtomicBool::new(false);
/// The window's thread is there.
static SERVED: AtomicBool = AtomicBool::new(false);
static CHANGED: Mutex<Option<fn()>> = Mutex::new(None);

fn noted() -> std::sync::MutexGuard<'static, HashMap<isize, Progress>> {
    NOTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the tile with these windows shows.
pub fn of(windows: impl Iterator<Item = HWND>) -> Option<Progress> {
    let n = noted();
    if n.is_empty() {
        return None;
    }
    together(windows.filter_map(|w| n.get(&(w.0 as isize)).copied()))
}

/// Whether Hull is to know of it. `changed` is called from another thread when a tile may look different.
pub fn want(on: bool, changed: fn()) {
    *CHANGED.lock().unwrap_or_else(|e| e.into_inner()) = Some(changed);
    if WANTED.swap(on, Ordering::SeqCst) == on {
        return;
    }
    if on && !SERVED.swap(true, Ordering::SeqCst) {
        let thread = std::thread::Builder::new().name("hull-progress".into()).spawn(|| {
            loop {
                let listened = serve();
                SERVED.store(false, Ordering::SeqCst);
                // Turned on again while it was closing: once more, unless another thread has begun.
                if !listened || !WANTED.load(Ordering::SeqCst) || SERVED.swap(true, Ordering::SeqCst) {
                    return;
                }
            }
        });
        if thread.is_err() {
            SERVED.store(false, Ordering::SeqCst);
        }
    }
}

/// The window programs are to be sent to instead of `explorers` (none: there is no Explorer), if the settings say so.
/// Once programs are sent elsewhere, `let_go` ends it.
pub fn instead_of(explorers: HWND) -> Option<HWND> {
    EXPLORERS.store(explorers.0 as isize, Ordering::SeqCst);
    let ours = OURS.load(Ordering::SeqCst);
    (ours != 0 && WANTED.load(Ordering::SeqCst)).then_some(HWND(ours as *mut _))
}

/// Takes the window away when it is not wanted. Programs that have it look again by themselves, and find Explorer's.
pub fn let_go() {
    let ours = OURS.load(Ordering::SeqCst);
    if ours != 0 && !WANTED.load(Ordering::SeqCst) {
        unsafe {
            let _ = PostMessageW(Some(HWND(ours as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Hull ends.
pub fn stop() {
    WANTED.store(false, Ordering::SeqCst);
    let_go();
}

fn shell_hook() -> u32 {
    static MSG: LazyLock<u32> = LazyLock::new(|| unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) });
    *MSG
}

/// Listens until the window is closed. False: there is no window.
fn serve() -> bool {
    unsafe {
        let hinst = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default();
        let wc = WNDCLASSW { lpfnWndProc: Some(list_proc), hInstance: hinst, lpszClassName: w!("HullTaskList"), ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = match CreateWindowExW(Default::default(), w!("HullTaskList"), PCWSTR::null(), Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst), None) {
            Ok(h) => h,
            Err(e) => {
                crate::log!("progress: no window: {e}");
                return false;
            }
        };
        // Hull may run as administrator; the programs do not.
        for m in NAMED.iter().chain(&PLAIN).chain(&[VALUE, STATE, shell_hook()]) {
            let _ = ChangeWindowMessageFilterEx(hwnd, *m, MSGFLT_ALLOW, None);
        }
        OURS.store(hwnd.0 as isize, Ordering::SeqCst);
        // Turned off again before it was there.
        let_go();
        crate::log!("progress: listening");
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        crate::log!("progress: no longer listening");
        true
    }
}

unsafe extern "system" fn list_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        VALUE | STATE => {
            note(wp.0 as isize, msg, lp.0);
            pass_on(msg, wp, lp)
        }
        m if NAMED.contains(&m) => match Copied::of(lp.0) {
            Some(c) => {
                let (answer, came) = ask(msg, wp, LPARAM(c.atom as isize));
                if !came {
                    // Explorer may still get to it: what it names has to stay.
                    std::mem::forget(c);
                }
                answer
            }
            None => pass_on(msg, wp, lp),
        },
        m if PLAIN.contains(&m) || m == shell_hook() => pass_on(msg, wp, lp),
        WM_DESTROY => {
            OURS.store(0, Ordering::SeqCst);
            noted().clear();
            changed();
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

fn changed() {
    let f = *CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = f {
        f();
    }
}

fn note(window: isize, msg: u32, l: isize) {
    let alive = |w: isize| unsafe { IsWindow(Some(HWND(w as *mut _))) }.as_bool();
    let differs = {
        let mut n = noted();
        let was = n.get(&window).copied();
        let now = after(was, msg, l).filter(|_| alive(window));
        match now {
            Some(p) => {
                if was.is_none() {
                    // One that closed in the middle never says that it is over.
                    n.retain(|w, _| alive(*w));
                }
                n.insert(window, p);
            }
            None => _ = n.remove(&window),
        }
        was.map(|p| p.seen()) != now.map(|p| p.seen())
    };
    if differs {
        changed();
    }
}

fn explorers() -> Option<HWND> {
    let h = HWND(EXPLORERS.load(Ordering::SeqCst) as *mut _);
    (!h.is_invalid()).then_some(h)
}

/// On to Explorer as it came: what was posted is posted, what waits for an answer gets Explorer's.
fn pass_on(msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if InSendMessageEx(None) != 0 {
            return ask(msg, wp, lp).0;
        }
        if let Some(h) = explorers() {
            let _ = PostMessageW(Some(h), msg, wp, lp);
        }
        LRESULT(0)
    }
}

/// Explorer's answer, and whether it is done with what the message names.
fn ask(msg: u32, wp: WPARAM, lp: LPARAM) -> (LRESULT, bool) {
    let Some(h) = explorers() else { return (LRESULT(0), true) };
    let mut r = 0usize;
    let ok = unsafe { SendMessageTimeoutW(h, msg, wp, lp, SMTO_ABORTIFHUNG, WAIT, Some(&mut r)) };
    (LRESULT(r as isize), ok.0 != 0 || !unsafe { IsWindow(Some(h)) }.as_bool())
}

/// The name of an atom for shared memory: a mark, the handle in the process it was made for, and that process.
const NAME: usize = 24;
const MARK: &[u8; 8] = b"MARC\0\0\0\0";
/// What the memory begins with: how long it is without this, a mark, the sender's process, the receiver's.
const HEAD: usize = 16;
const HEAD_MARK: u32 = 0xBAFF_1AFF;
/// More is no set of buttons or their pictures.
const MOST: usize = 16 << 20;

/// Six bits a character, as in uuencode with ` for 0, three bytes as a number with the first one lowest. Pure.
fn spelled(b: &[u8; NAME]) -> String {
    b.chunks(3)
        .flat_map(|c| {
            let v = u32::from_le_bytes([c[0], c[1], c[2], 0]);
            (0..4).map(move |i| match (v >> (6 * i)) & 63 {
                0 => '`',
                n => (n as u8 + 32) as char,
            })
        })
        .collect()
}

fn read_name(s: &[u16]) -> Option<[u8; NAME]> {
    if s.len() != NAME / 3 * 4 {
        return None;
    }
    let mut b = [0; NAME];
    for (c, out) in s.chunks(4).zip(b.chunks_mut(3)) {
        let mut v = 0u32;
        for (i, c) in c.iter().enumerate() {
            v |= ((c.checked_sub(32).filter(|c| *c <= 64)? & 63) as u32) << (6 * i);
        }
        out.copy_from_slice(&v.to_le_bytes()[..3]);
    }
    Some(b)
}

/// The handle and the process a name has, and the other way round. Pure.
fn place(b: &[u8; NAME]) -> Option<(u64, u32)> {
    (b[..8] == MARK[..] && b[20..] == [0; 4]).then(|| (u64::from_le_bytes(b[8..16].try_into().unwrap()), u32::from_le_bytes(b[16..20].try_into().unwrap())))
}

fn name_of(handle: u64, process: u32) -> String {
    let mut b = [0; NAME];
    b[..8].copy_from_slice(MARK);
    b[8..16].copy_from_slice(&handle.to_le_bytes());
    b[16..20].copy_from_slice(&process.to_le_bytes());
    spelled(&b)
}

/// The same block from one process to another. None: it is no such block. Pure.
fn addressed(block: &[u8], from: u32, to: u32) -> Option<Vec<u8>> {
    let n = |at: usize| Some(u32::from_le_bytes(block.get(at..at + 4)?.try_into().ok()?));
    let long = (n(0)? as usize).checked_add(HEAD)?;
    if n(4)? != HEAD_MARK || long > MOST {
        return None;
    }
    let mut v = block.get(..long)?.to_vec();
    v[8..12].copy_from_slice(&from.to_le_bytes());
    v[12..16].copy_from_slice(&to.to_le_bytes());
    Some(v)
}

/// What a message named, made again for Explorer, until Explorer has answered.
struct Copied {
    atom: u16,
    process: OwnedHandle,
    /// The memory, as a handle of Explorer's.
    there: HANDLE,
}

fn owned(h: HANDLE) -> OwnedHandle {
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

fn raw(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

impl Copied {
    /// None: it names nothing Hull knows the form of, or there is nobody to make it for.
    fn of(atom: isize) -> Option<Self> {
        let atom = u16::try_from(atom).ok().filter(|a| *a >= 0xC000)?;
        let to = util::window_pid(explorers()?);
        unsafe {
            let mut s = [0u16; 64];
            let n = GlobalGetAtomNameW(atom, &mut s) as usize;
            let (handle, process) = place(&read_name(&s[..n])?)?;
            let me = GetCurrentProcessId();
            if process != me || to == 0 {
                return None;
            }
            let block = addressed(&read(HANDLE(handle as usize as *mut _))?, me, to)?;
            Self::make(&block, to)
        }
    }

    unsafe fn make(block: &[u8], to: u32) -> Option<Self> {
        unsafe {
            let here = owned(CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, block.len() as u32, PCWSTR::null()).ok()?);
            let p = MapViewOfFile(raw(&here), FILE_MAP_WRITE, 0, 0, 0);
            if p.Value.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(block.as_ptr(), p.Value as *mut u8, block.len());
            let _ = UnmapViewOfFile(p);
            let process = owned(OpenProcess(PROCESS_DUP_HANDLE, false, to).ok()?);
            let mut there = HANDLE::default();
            DuplicateHandle(GetCurrentProcess(), raw(&here), raw(&process), &mut there, 0, false, DUPLICATE_SAME_ACCESS).ok()?;
            let atom = GlobalAddAtomW(&HSTRING::from(name_of(there.0 as usize as u64, to)));
            // Without a name it is given back at once.
            let it = Self { atom, process, there };
            (atom != 0).then_some(it)
        }
    }
}

impl Drop for Copied {
    fn drop(&mut self) {
        unsafe {
            if self.atom != 0 {
                GlobalDeleteAtom(self.atom);
            }
            let _ = DuplicateHandle(raw(&self.process), self.there, HANDLE::default(), std::ptr::null_mut(), 0, false, DUPLICATE_CLOSE_SOURCE);
        }
    }
}

/// All there is in the memory of this handle.
fn read(h: HANDLE) -> Option<Vec<u8>> {
    unsafe {
        let p = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
        if p.Value.is_null() {
            return None;
        }
        let mut m = MEMORY_BASIC_INFORMATION::default();
        let n = VirtualQuery(Some(p.Value), &mut m, size_of::<MEMORY_BASIC_INFORMATION>());
        let v = (n != 0 && m.RegionSize <= MOST + 0x10000).then(|| std::slice::from_raw_parts(p.Value as *const u8, m.RegionSize).to_vec());
        let _ = UnmapViewOfFile(p);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_goes_on_stops_fails_and_is_over() {
        let p = |how, part| Some(Progress { how, part });
        let half = after(None, VALUE, 32768);
        assert_eq!(half.map(|p| p.seen()), Some((How::Going, Some(50))), "a value alone begins it");
        let paused = after(half, STATE, 8);
        assert_eq!(paused.map(|p| p.seen()), Some((How::Paused, Some(50))), "and stays where it was");
        assert_eq!(after(paused, VALUE, 65535), p(How::Paused, Some(1.0)));
        assert_eq!(after(paused, STATE, 4).map(|p| p.how), Some(How::Failed));
        assert_eq!(after(half, STATE, 1), p(How::Unknown, None));
        assert_eq!(after(p(How::Unknown, None), VALUE, 0), p(How::Going, Some(0.0)));
        assert_eq!(after(paused, STATE, 0), None);
        assert_eq!(after(None, STATE, 2), p(How::Going, None));
    }

    #[test]
    fn the_most_urgent_of_an_apps_windows_shows() {
        let p = |how, part| Progress { how, part: Some(part) };
        let t = |all: &[Progress]| together(all.iter().copied());
        assert_eq!(t(&[]), None);
        assert_eq!(t(&[p(How::Going, 0.9), p(How::Going, 0.2), p(How::Unknown, 0.0)]), Some(p(How::Going, 0.2)));
        assert_eq!(t(&[p(How::Going, 0.2), p(How::Failed, 0.9), p(How::Paused, 0.1)]), Some(p(How::Failed, 0.9)));
    }

    #[test]
    fn a_name_is_read_and_spelled_as_windows_does() {
        // From a program that set a tip.
        let said = "-%D4#!`````7\"````````@;5````````";
        assert_eq!(said.len(), 32);
        let b = read_name(&said.encode_utf16().collect::<Vec<_>>()).unwrap();
        let (h, pid) = place(&b).unwrap();
        assert_eq!(name_of(h, pid), said);
        assert_eq!(h, 0x25c);
        assert!(read_name(&[65; 31]).is_none());
        assert!(place(&[0; NAME]).is_none());
    }

    #[test]
    fn only_such_a_block_goes_on_with_new_addresses() {
        let mut b = Vec::new();
        for n in [4u32, HEAD_MARK, 11, 22, 0xABCD] {
            b.extend(n.to_le_bytes());
        }
        b.resize(4096, 0);
        let v = addressed(&b, 22, 33).unwrap();
        assert_eq!(v.len(), 20, "no more than was sent");
        assert_eq!((&v[8..12], &v[12..16], &v[16..]), (&22u32.to_le_bytes()[..], &33u32.to_le_bytes()[..], &b[16..20]));
        b[0..4].copy_from_slice(&5000u32.to_le_bytes());
        assert!(addressed(&b, 22, 33).is_none(), "longer than the memory");
        b[4] = 0;
        assert!(addressed(&b, 22, 33).is_none());
        assert!(addressed(&[1, 2], 1, 2).is_none());
    }

    #[test]
    fn another_process_gets_what_was_made_for_it_and_nothing_stays() {
        use std::process::{Command, Stdio};
        let mut child = Command::new("cmd").args(["/c", "pause"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let block: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        let theirs = HANDLE(child.as_raw_handle());
        let look = |h: HANDLE| unsafe {
            let mut mine = HANDLE::default();
            DuplicateHandle(theirs, h, GetCurrentProcess(), &mut mine, 0, false, DUPLICATE_SAME_ACCESS).ok()?;
            read(raw(&owned(mine)))
        };
        let c = unsafe { Copied::make(&block, child.id()) }.unwrap();
        let (atom, there) = (c.atom, c.there);
        let mut s = [0u16; 64];
        let n = unsafe { GlobalGetAtomNameW(atom, &mut s) } as usize;
        assert_eq!(place(&read_name(&s[..n]).unwrap()), Some((there.0 as usize as u64, child.id())));
        assert_eq!(look(there).unwrap()[..5000], block[..]);
        drop(c);
        assert!(look(there).is_none(), "given back");
        let _ = child.kill();
        let _ = child.wait();
    }
}
