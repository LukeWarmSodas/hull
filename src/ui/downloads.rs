//! A file that has just arrived in the Downloads folder: it waits on a card under the bar, like a screenshot (see
//! `capture`). Off until it is switched on, and nothing runs while it is off.
//!
//! Windows tells of every change in the folder. Browsers load into a file of another name (`.crdownload`, `.part`, `.tmp`)
//! and rename it when it is whole; a file copied there is done when nobody writes to it any more. Names stay out of the log.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{capture, config, gdi, spawn, ui_call, with_app};
use crate::sys::image::{self, Image};
use crate::sys::watch::{Of, Watch};
use crate::{sys, util};

/// Files that arrive this close together are on one card.
const TOGETHER: Duration = Duration::from_millis(700);
const AT_MOST: Duration = Duration::from_secs(4);
/// How soon a file somebody still writes to is looked at again, unless Windows tells of it before: at first, and at last.
const AGAIN: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(30)];
/// The folder is not there (a drive that was taken out): it is looked for this often.
const MISSING: Duration = Duration::from_secs(300);
/// Where the user says which folder it is.
const WHERE: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";

/// One that arrived.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: String,
    pub size: u64,
}

impl File {
    pub fn name(&self) -> &str {
        util::file_name(&self.path)
    }
}

/// What a browser calls a file it is still loading.
const LOADING: [&str; 9] = ["crdownload", "part", "partial", "download", "opdownload", "filepart", "aria2", "!ut", "crswap"];

fn ending(name: &str) -> String {
    name.rsplit_once('.').map(|n| n.1.to_lowercase()).unwrap_or_default()
}

/// Whether a file of this name is not done yet: a browser's own, or the temporary one of any program. Pure.
fn unfinished(name: &str) -> bool {
    let e = ending(name);
    e == "tmp" || e == "temp" || LOADING.contains(&e.as_str())
}

/// Files no person put there. Pure.
fn aside(name: &str) -> bool {
    name.starts_with("~$") || ["desktop.ini", "thumbs.db"].iter().any(|n| name.eq_ignore_ascii_case(n))
}

/// What happened to a file, as Windows tells it.
mod did {
    pub const ADDED: u32 = 1;
    pub const REMOVED: u32 = 2;
    pub const RENAMED_FROM: u32 = 4;
    pub const RENAMED_TO: u32 = 5;
}

/// What is known of the folder from what changed in it.
#[derive(Default)]
struct Folder {
    /// New, but perhaps not whole yet.
    waiting: Vec<String>,
    /// The name a file had, until Windows says the one it has now, and whether it is new.
    from: Option<(String, bool)>,
    /// Files that were there and made room just now, by a new name or by going.
    renamed: Vec<(String, Instant)>,
    removed: Vec<(String, Instant)>,
}

impl Folder {
    /// Takes in what changed. Returns what is whole now, as its browser says. Pure.
    fn take(&mut self, changes: &[(u32, String)], now: Instant) -> Vec<String> {
        // A program that saves its own file does so at once.
        let fresh = |v: &mut Vec<(String, Instant)>| v.retain(|n| now.duration_since(n.1) < Duration::from_secs(5));
        fresh(&mut self.renamed);
        fresh(&mut self.removed);
        let mut done: Vec<String> = Vec::new();
        for (what, name) in changes {
            let drop_from = |v: &mut Vec<String>| {
                let n = v.len();
                v.retain(|w| w != name);
                v.len() < n
            };
            match *what {
                did::ADDED if !unfinished(name) && !aside(name) => {
                    drop_from(&mut self.waiting);
                    self.waiting.push(name.clone());
                }
                did::REMOVED => {
                    // Firefox keeps the name free with an empty file, which goes when the real one comes.
                    if !drop_from(&mut self.waiting) && !drop_from(&mut done) {
                        self.removed.push((name.clone(), now));
                    }
                }
                did::RENAMED_FROM => {
                    let new = drop_from(&mut self.waiting);
                    if !new && !unfinished(name) {
                        self.renamed.push((name.clone(), now));
                    }
                    self.from = Some((name.clone(), new));
                }
                did::RENAMED_TO => {
                    let Some((from, new)) = self.from.take() else { continue };
                    if aside(name) || unfinished(name) {
                        continue;
                    }
                    if new {
                        // Still new under its new name.
                        self.waiting.push(name.clone());
                    } else if unfinished(&from) {
                        // Word and others write a temporary file and put it in the old one's place: that is no download.
                        let own = !LOADING.contains(&ending(&from).as_str());
                        let saved = self.renamed.iter().any(|r| r.0 == *name) || own && self.removed.iter().any(|r| r.0 == *name);
                        if !saved {
                            drop_from(&mut self.waiting);
                            done.push(name.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        done
    }
}

/// How a file is that has just arrived.
#[derive(Debug, PartialEq)]
enum State {
    /// Whole, and how big.
    Whole(u64),
    /// Nothing is in it: a name kept free, or the beginning of a copy. Windows tells when something comes.
    Empty,
    /// Somebody writes to it.
    Busy,
    /// Gone, a folder, hidden, or in the cloud only.
    Not,
}

fn state(path: &Path) -> State {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_SYSTEM, FILE_SHARE_DELETE, FILE_SHARE_READ};
    let Ok(m) = std::fs::metadata(path) else { return State::Not };
    let not = FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_OFFLINE.0 | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;
    if !m.is_file() || m.file_attributes() & not != 0 {
        return State::Not;
    }
    // Opened for a moment in a way that fails while another program has it open to write, and that keeps nobody from
    // renaming it.
    match std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0).open(path) {
        // Its size again: it may have been finished in between.
        Ok(f) => match f.metadata().map(|m| m.len()).unwrap_or(0) {
            0 => State::Empty,
            n => State::Whole(n),
        },
        // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
        Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => State::Busy,
        Err(_) => State::Not,
    }
}

/// Follows a folder until `on` says no (asked whenever something changed), and tells of the files that arrive in it.
/// `folder` says which one it is.
fn follow(folder: impl Fn() -> Option<PathBuf>, on: impl Fn() -> bool, tell: impl Fn(Vec<File>)) {
    let mut at = folder();
    'folder: loop {
        let mut w = Watch::default();
        let there = at.as_ref().is_some_and(|d| w.folder(0, d, Of::Files));
        w.key(1, WHERE);
        let mut known = Folder::default();
        // Arrived, and not told of yet: since when, and until when it is waited for more.
        let mut new: Vec<File> = Vec::new();
        let (mut first, mut last) = (Instant::now(), Instant::now());
        let (mut busy, mut pause) = (false, AGAIN[0]);
        loop {
            let most = if !new.is_empty() {
                Some(TOGETHER)
            } else if busy {
                Some(pause)
            } else if !there {
                Some(MISSING)
            } else {
                None
            };
            let change = w.wait(most);
            if !on() {
                return;
            }
            // Another folder was chosen, or its drive came or went.
            if change.as_ref().is_some_and(|c| c.id == 1) || !w.has(0) {
                let now = folder();
                if now != at || !w.has(0) {
                    at = now;
                    if change.is_some() && !w.has(0) {
                        std::thread::sleep(AGAIN[0]);
                    }
                    continue 'folder;
                }
            }
            let Some(dir) = &at else { continue };
            let changes: Vec<(u32, String)> = change.and_then(|c| Some(c.did.into_iter().zip(c.names?).collect())).unwrap_or_default();
            pause = if changes.is_empty() { (pause * 2).min(AGAIN[1]) } else { AGAIN[0] };
            let mut came: Vec<File> = Vec::new();
            for name in known.take(&changes, Instant::now()) {
                let path = dir.join(&name);
                match state(&path) {
                    State::Whole(size) => came.push(File { path: path.to_string_lossy().into_owned(), size }),
                    // A virus scanner has it, or the browser writes down where it is from.
                    State::Busy | State::Empty => known.waiting.push(name),
                    State::Not => {}
                }
            }
            busy = false;
            known.waiting.retain(|name| {
                let path = dir.join(name);
                match state(&path) {
                    State::Whole(size) => {
                        came.push(File { path: path.to_string_lossy().into_owned(), size });
                        false
                    }
                    State::Empty => true,
                    State::Busy => {
                        busy = true;
                        true
                    }
                    State::Not => false,
                }
            });
            if !came.is_empty() {
                last = Instant::now();
                if new.is_empty() {
                    first = last;
                }
                for f in came {
                    new.retain(|n| n.path != f.path);
                    new.push(f);
                }
            }
            if !new.is_empty() && (last.elapsed() >= TOGETHER || first.elapsed() >= AT_MOST) {
                // One may have gone again: unpacked, moved on, renamed.
                new.retain(|f| Path::new(&f.path).exists());
                tell(std::mem::take(&mut new));
            }
        }
    }
}

/// Whether it is wanted, and whether its thread is there.
static STATE: Mutex<(bool, bool)> = Mutex::new((false, false));

/// Follows the Downloads folder from now on, or no longer. Switched off, its thread ends with the next change there.
pub fn set(on: bool) {
    // Pictures and films have a folder of nobody.
    let on = on && !super::film::on() && !super::shots::active();
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    s.0 = on;
    if !on || s.1 {
        return;
    }
    s.1 = true;
    spawn("hull-downloads", || {
        let wanted = || {
            let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
            s.1 = s.0;
            s.0
        };
        follow(|| sys::apps::known_folder(&windows::Win32::UI::Shell::FOLDERID_Downloads), wanted, |files| {
            let Some(f) = files.first() else { return };
            let pic = image::thumbnail(&f.path, 240);
            ui_call(move || arrived(files, pic));
        });
    });
}

fn arrived(files: Vec<File>, pic: Option<(Arc<Image>, bool)>) {
    // Nothing comes up over a game or a film, nor while nobody wants to be disturbed.
    let full = super::covered().is_some_and(|s| super::taskbar::same(&s, &gdi::screen()));
    if full || !config::get().island_shows("downloads") || with_app(|a| a.quick.focus).unwrap_or(true) {
        return;
    }
    capture::show_files(files, pic);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    const A: u32 = did::ADDED;
    const R: u32 = did::REMOVED;
    const F: u32 = did::RENAMED_FROM;
    const T: u32 = did::RENAMED_TO;

    fn after(f: &mut Folder, c: &[(u32, &str)]) -> Vec<String> {
        f.take(&c.iter().map(|c| (c.0, c.1.to_string())).collect::<Vec<_>>(), Instant::now())
    }

    #[test]
    fn what_a_browser_renames_is_whole() {
        let mut f = Folder::default();
        // Chrome and Edge.
        assert!(after(&mut f, &[(A, "5f1c.tmp"), (F, "5f1c.tmp"), (T, "Unconfirmed 1234.crdownload")]).is_empty());
        assert!(after(&mut f, &[(3, "Unconfirmed 1234.crdownload")]).is_empty());
        assert_eq!(after(&mut f, &[(F, "Unconfirmed 1234.crdownload"), (T, "report.pdf")]), ["report.pdf"]);
        // Firefox, which keeps the name free with an empty file.
        assert!(after(&mut f, &[(A, "photo.zip"), (A, "aB3x.zip.part")]).is_empty());
        assert_eq!(f.waiting, ["photo.zip"], "empty: it is not told of");
        assert_eq!(after(&mut f, &[(R, "photo.zip"), (F, "aB3x.zip.part"), (T, "photo.zip")]), ["photo.zip"]);
        // Over one that is there.
        assert_eq!(after(&mut f, &[(R, "report.pdf"), (F, "Unconfirmed 9.crdownload"), (T, "report.pdf")]), ["report.pdf"]);
        // The two halves of a name's change, told apart.
        assert!(after(&mut f, &[(F, "x.part")]).is_empty());
        assert_eq!(after(&mut f, &[(T, "x.iso")]), ["x.iso"]);
        assert!(f.waiting.is_empty());
    }

    #[test]
    fn what_is_no_download() {
        let mut f = Folder::default();
        assert!(after(&mut f, &[(F, "a.txt"), (T, "b.txt")]).is_empty(), "renamed by hand");
        assert!(after(&mut f, &[(A, "~$text.docx"), (A, "9A1B.tmp"), (F, "text.docx"), (T, "77C0.tmp"), (F, "9A1B.tmp"), (T, "text.docx"), (R, "77C0.tmp")]).is_empty(), "saved by Word");
        assert!(after(&mut f, &[(A, "n.tmp"), (R, "notes.md"), (F, "n.tmp"), (T, "notes.md")]).is_empty(), "saved by an editor");
        assert!(after(&mut f, &[(A, "desktop.ini"), (3, "a.txt"), (R, "a.txt")]).is_empty());
        assert!(f.waiting.is_empty());
        // A new one that gets another name is still new.
        after(&mut f, &[(A, "New.zip"), (F, "New.zip"), (T, "trip.zip")]);
        assert_eq!(f.waiting, ["trip.zip"]);
        after(&mut f, &[(R, "trip.zip")]);
        assert!(f.waiting.is_empty());
    }

    /// In a folder of its own, the way browsers and Explorer do it.
    #[test]
    fn files_arrive() {
        let dir = std::env::temp_dir().join(format!("hull-downloads-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<File>>();
        let on = Arc::new(AtomicBool::new(true));
        let (d, o) = (dir.clone(), on.clone());
        let thread = std::thread::spawn(move || follow(|| Some(d.clone()), || o.load(Ordering::SeqCst), |f| tx.send(f).unwrap()));
        std::thread::sleep(Duration::from_millis(300));
        let p = |n: &str| dir.join(n);
        let next = |why: &str| {
            let mut v: Vec<(String, u64)> = rx.recv_timeout(Duration::from_secs(20)).expect(why).iter().map(|f| (f.name().to_string(), f.size)).collect();
            v.sort();
            v
        };
        let one = |n: &str, size| vec![(n.to_string(), size)];
        // Chrome.
        std::fs::write(p("Unconfirmed 1.crdownload"), b"12345").unwrap();
        std::fs::rename(p("Unconfirmed 1.crdownload"), p("a.pdf")).unwrap();
        assert_eq!(next("Chrome"), one("a.pdf", 5));
        // Firefox.
        std::fs::write(p("b.zip"), b"").unwrap();
        std::fs::write(p("x1.zip.part"), b"123").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err(), "not yet");
        std::fs::rename(p("x1.zip.part"), p("b.zip")).unwrap();
        assert_eq!(next("Firefox"), one("b.zip", 3));
        // Copied there, slowly: not before it is whole.
        {
            use std::io::Write;
            let mut f = std::fs::File::create(p("c.iso")).unwrap();
            f.write_all(b"12").unwrap();
            f.flush().unwrap();
            assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err(), "still written to");
            f.write_all(b"34").unwrap();
        }
        assert_eq!(next("a copy"), one("c.iso", 4));
        // Ten at once: one card.
        for i in 0..10 {
            std::fs::write(p(&format!("d{i}.txt")), b"1").unwrap();
        }
        assert_eq!(next("ten").len(), 10);
        // Renamed, changed, deleted, a folder: nothing.
        std::fs::rename(p("a.pdf"), p("e.pdf")).unwrap();
        std::fs::write(p("b.zip"), b"1234").unwrap();
        std::fs::remove_file(p("c.iso")).unwrap();
        std::fs::create_dir(p("folder")).unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err());
        on.store(false, Ordering::SeqCst);
        std::fs::write(p("last.txt"), b"1").unwrap();
        thread.join().unwrap();
        assert!(rx.try_recv().is_err(), "switched off");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
