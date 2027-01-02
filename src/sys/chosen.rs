//! What was chosen in the search for what was typed, so that it is the first result the next time.
//!
//! Each pair of them has a number: one more every time it is chosen, one less when something else is chosen for the same
//! letters. From two on it counts, for these letters and for every beginning of them: one odd choice changes nothing, and a
//! new habit takes over after two or three.
//!
//! What was typed is private. It is in one file, `%LOCALAPPDATA%\Hull\chosen`, encrypted for this Windows account as the
//! clipboard history is, and never in the log. Only choices of apps, commands and settings pages come here at all
//! (`launcher::kept_as`): no file, no window, nothing that was looked for on the web.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::clip_store::{now, read_file, write_file};

/// A pair counts for no more than this, or an old habit would take as many choices to leave.
const TOP: u8 = 5;
/// As often it has to be chosen before it changes anything.
const COUNTS: u32 = 2;
/// The most pairs that are kept, for how long after the last time (milliseconds), and the longest text.
const MOST: usize = 300;
const KEPT_FOR: u64 = 180 * 86_400_000;
const LONGEST: usize = 40;

#[derive(Clone, Debug, PartialEq)]
struct Pair {
    /// In small letters.
    typed: String,
    what: String,
    n: u8,
    /// When it was chosen last (milliseconds since 1970).
    at: u64,
}

static PAIRS: Mutex<Vec<Pair>> = Mutex::new(Vec::new());
/// Held by the one that reads or writes the file.
static FILE: Mutex<()> = Mutex::new(());
/// The file follows the list: what was in it has been read, and this is not a test.
static FOLLOWS: AtomicBool = AtomicBool::new(false);
/// All was forgotten before the file was read.
static FORGOTTEN: AtomicBool = AtomicBool::new(false);

// ------------------------------------------------------------------------------------------------------------- all pure

/// `what` was chosen for `typed`.
fn note(v: &mut Vec<Pair>, typed: &str, what: &str, now: u64) {
    if typed.is_empty() || typed.chars().count() > LONGEST || typed.contains(char::is_control) {
        return;
    }
    let mut n = 1;
    v.retain_mut(|p| {
        let same = p.typed == typed;
        if same && p.what == what {
            n = (p.n + 1).min(TOP);
            return false;
        }
        if same {
            p.n = (p.n - 1).max(1);
        }
        true
    });
    v.push(Pair { typed: typed.into(), what: what.into(), n, at: now });
    tidy(v, now);
}

/// The last chosen one is the last in the list; old ones go, and the oldest of too many.
fn tidy(v: &mut Vec<Pair>, now: u64) {
    v.retain(|p| p.at.saturating_add(KEPT_FOR) >= now);
    v.sort_by_key(|p| p.at);
    let over = v.len().saturating_sub(MOST);
    v.drain(..over);
}

/// What goes up for `q` (small letters), the first one first: what is chosen for just these letters, then what is chosen most for
/// those that begin with them, then what was chosen last.
fn up_for(v: &[Pair], q: &str) -> Vec<String> {
    let mut all: Vec<(u32, u32, usize, &str)> = Vec::new();
    for (i, p) in v.iter().enumerate().filter(|(_, p)| !q.is_empty() && p.typed.starts_with(q)) {
        let (n, just) = (p.n as u32, if p.typed == q && p.n as u32 >= COUNTS { p.n as u32 } else { 0 });
        match all.iter_mut().find(|a| a.3 == p.what) {
            Some(a) => *a = (a.0 + just, a.1 + n, i, a.3),
            None => all.push((just, n, i, &p.what)),
        }
    }
    all.retain(|a| a.1 >= COUNTS);
    all.sort_by(|a, b| b.cmp(a));
    all.into_iter().map(|a| a.3.to_string()).collect()
}

fn to_text(v: &[Pair]) -> String {
    v.iter().map(|p| format!("{}\t{}\t{}\t{}\n", p.n, p.at, p.what, p.typed)).collect()
}

/// Reads what `to_text` wrote, without the lines that are something else.
fn from_text(s: &str) -> Vec<Pair> {
    let pair = |l: &str| {
        let mut f = l.splitn(4, '\t');
        let (n, at, what, typed) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()?, f.next()?);
        ((1..=TOP).contains(&n) && !what.is_empty() && !typed.is_empty()).then(|| Pair { typed: typed.into(), what: what.into(), n, at })
    };
    s.lines().filter_map(pair).collect()
}

// ------------------------------------------------------------------------------------------------------------- the list

fn with<T>(f: impl FnOnce(&mut Vec<Pair>) -> T) -> T {
    f(&mut PAIRS.lock().unwrap_or_else(|p| p.into_inner()))
}

fn path() -> PathBuf {
    crate::aside::data_folder().join("chosen")
}

fn worker(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("hull-chosen".into()).spawn(move || {
        let _held = FILE.lock();
        f();
    });
}

/// Hull starts: what was kept is read. `on_disk`: not for a self-test or pictures of Hull, which keep nothing.
pub fn start(on_disk: bool) {
    if !on_disk {
        return;
    }
    worker(|| {
        let was = read_file(&path()).and_then(|b| String::from_utf8(b).ok()).map(|s| from_text(&s)).unwrap_or_default();
        let fresh = with(|v| {
            // Chosen while it was on its way: newer than what was kept.
            let fresh = std::mem::take(v);
            if !FORGOTTEN.load(Ordering::SeqCst) {
                *v = was;
            }
            fresh.iter().for_each(|p| note(v, &p.typed, &p.what, p.at));
            FOLLOWS.store(true, Ordering::SeqCst);
            !fresh.is_empty()
        });
        if fresh || FORGOTTEN.load(Ordering::SeqCst) {
            write();
        }
    });
}

/// Writes the list as it is now, or takes the file away when nothing is left. (With `FILE` held.)
fn write() {
    let text = with(|v| to_text(v));
    let done = if text.is_empty() {
        std::fs::remove_file(path()).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(|e| e.to_string())
    } else {
        std::fs::create_dir_all(crate::aside::data_folder()).map_err(|e| e.to_string()).and_then(|_| write_file(&path(), text.as_bytes()))
    };
    if let Err(e) = done {
        crate::log!("search: what was chosen could not be saved: {e}");
    }
}

fn save() {
    if FOLLOWS.load(Ordering::SeqCst) {
        worker(write);
    }
}

/// `what` was chosen for `typed` (small letters).
pub fn add(typed: &str, what: &str) {
    with(|v| note(v, typed, what, now()));
    save();
}

/// What goes up for `q` (small letters), the first one first.
pub fn up(q: &str) -> Vec<String> {
    with(|v| up_for(v, q))
}

/// How many pairs are kept.
pub fn count() -> usize {
    with(|v| v.len())
}

/// All of it goes, here at once and on the disk.
pub fn forget() {
    with(|v| {
        v.clear();
        FORGOTTEN.store(true, Ordering::SeqCst);
    });
    save();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(choices: &[(&str, &str)]) -> Vec<Pair> {
        let mut v = Vec::new();
        for (i, (typed, what)) in choices.iter().enumerate() {
            note(&mut v, typed, what, i as u64);
        }
        v
    }

    #[test]
    fn a_habit_goes_up_and_one_odd_choice_does_not() {
        let once = after(&[("co", "code")]);
        assert!(up_for(&once, "co").is_empty());
        let twice = after(&[("co", "code"), ("co", "code")]);
        assert_eq!((up_for(&twice, "co"), up_for(&twice, "c")), (vec!["code".to_string()], vec!["code".to_string()]));
        // Not for other letters, for more of them, or for none.
        assert!(up_for(&twice, "cod").is_empty() && up_for(&twice, "o").is_empty() && up_for(&twice, "").is_empty());
        // Letters that begin the same are added up.
        assert_eq!(up_for(&after(&[("co", "code"), ("cod", "code")]), "co"), ["code"]);
        // However long the habit: once is nothing, and the third time the other one is first.
        let mut all = vec![("co", "code"); 40];
        for (times, first) in [(1, "code"), (2, "code"), (3, "copilot")] {
            all.push(("co", "copilot"));
            assert_eq!(up_for(&after(&all), "co")[0], first, "{times}");
        }
        assert_eq!(up_for(&after(&[vec![("co", "code"); 40], vec![("co", "copilot")]].concat()), "co"), ["code"]);
    }

    #[test]
    fn what_is_chosen_for_just_these_letters_is_first() {
        let v = after(&[("ch", "chrome"), ("ch", "chrome"), ("chr", "chrome"), ("chr", "chrome"), ("c", "calc"), ("c", "calc")]);
        assert_eq!(up_for(&v, "c"), ["calc", "chrome"]);
        assert_eq!(up_for(&v, "ch"), ["chrome"]);
    }

    #[test]
    fn a_few_hundred_are_kept_and_old_ones_go() {
        let mut v = Vec::new();
        for i in 0..MOST as u64 + 50 {
            note(&mut v, &format!("t{i}"), "x", i);
        }
        assert_eq!((v.len(), v[0].typed.as_str()), (MOST, "t50"));
        note(&mut v, "new", "x", KEPT_FOR + 200);
        assert_eq!(v.iter().filter(|p| p.at < 200).count(), 0);
        // Something long or strange was not typed to find an app.
        let n = v.len();
        note(&mut v, &"x".repeat(LONGEST + 1), "x", KEPT_FOR + 201);
        note(&mut v, "a\tb", "x", KEPT_FOR + 201);
        note(&mut v, "", "x", KEPT_FOR + 201);
        assert_eq!(v.len(), n);
    }

    #[test]
    fn it_is_kept_as_it_is() {
        let v = after(&[("ü b", "app:C:\\x y.exe"), ("co", "cmd:lock"), ("co", "cmd:lock")]);
        assert_eq!(from_text(&to_text(&v)), v);
        assert!(from_text("hello\n9\t1\tx\ty\n0\t1\tx\ty\n1\tz\tx\ty\n1\t1\t\ty\n").is_empty());
    }

    /// The one test that uses the list itself and its file (in the tests' own folder).
    #[test]
    fn forgetting_takes_the_file_too() {
        // Once the thread before has the file, and has let go of it.
        let wait = |there: bool| (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let _held = FILE.lock();
            path().exists() == there
        });
        start(true);
        for _ in 0..2 {
            add("sec", "cmd:secret");
        }
        assert_eq!(up("se"), ["cmd:secret"]);
        assert!(wait(true), "written");
        assert!(!std::fs::read(path()).unwrap().windows(6).any(|w| w == b"secret"), "nobody else reads it");
        forget();
        assert!(up("se").is_empty() && count() == 0);
        assert!(wait(false), "taken away");
    }
}
