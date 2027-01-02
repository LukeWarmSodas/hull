//! The sign on a pinned app's tile that the app is starting, until its window is there.
//!
//! Where the bar of the app in front will be, a short quiet line goes to and fro. It begins only after about half a second, so
//! an app that is quick never shows it. The window comes, and the line becomes that bar (see `taskbar`). It also ends when the
//! start fails, when the program ends again or only puts an icon into the tray, and after 20 seconds at the latest.
//!
//! What is starting is known by its pin, so the docks of all screens show the same.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor};

use super::opening::{self, Want};
use super::pins;
use crate::sys::{tasks::Task, tray};
use crate::util;

/// How long nothing shows.
const QUIET: f64 = 0.45;
/// How long it goes on for, at most.
pub const PATIENCE: f64 = 20.0;
/// How long a window may be there without coming to the front before its tile is as any other's.
const BEHIND: f64 = 0.6;
/// The program put an icon into the tray: its window comes now, or there is none.
const ICON: f64 = 1.5;
/// The program has ended: what it started in its place shows a window now, or nothing does.
const ENDED: f64 = 4.0;
/// Once to and fro, in seconds.
const ROUND: f64 = 1.7;

/// An app that is starting. Times are seconds of `util::uptime`.
struct Start {
    id: u32,
    pin: String,
    want: Want,
    /// When it was asked for, as processes count, and what was there then: the window in front, all windows, the tray's icons.
    since: u64,
    front: isize,
    known: HashSet<isize>,
    icons: HashSet<(u32, u32)>,
    began: f64,
    until: f64,
}

thread_local! {
    static STARTS: RefCell<Vec<Start>> = const { RefCell::new(Vec::new()) };
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// The line under the tile: how far its middle is from the tile's, how long it is, and how much of it there is (DIPs; 0 to 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub off: f32,
    pub w: f32,
    pub seen: f32,
}

/// The line `t` seconds after it came up: together it takes the place the bar will have. With reduced motion it stands there.
/// Pure.
pub fn mark(t: f64, still: bool) -> Mark {
    const W: f32 = 5.0;
    const WAY: f32 = 4.5;
    if still {
        return Mark { off: 0.0, w: 12.0, seen: 1.0 };
    }
    Mark { off: WAY * (t / ROUND * std::f64::consts::TAU).sin() as f32, w: W, seen: (t / 0.3).clamp(0.0, 1.0) as f32 }
}

/// What a window says about a start: nothing, that it is over, or that it is over soon (it opened behind another). `its`: it
/// is the app's; `new`: it came since; `front`: it is in front; `was`: it was in front when the app was asked for. Pure.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Says {
    Nothing,
    Soon,
    Over,
}

fn says(its: bool, new: bool, front: bool, was: bool) -> Says {
    match (its, new, front) {
        // Also a window it had already, which a second start brings forward.
        (true, _, true) if new || !was => Says::Over,
        (true, true, _) => Says::Soon,
        _ => Says::Nothing,
    }
}

/// The pin one of these names stands for, as the pins have it. Pure.
fn pin_of(pins: &[String], names: &[String]) -> Option<String> {
    pins.iter().find(|p| names.iter().any(|n| n.eq_ignore_ascii_case(p))).cloned()
}

fn tray_icons() -> HashSet<(u32, u32)> {
    tray::MODEL.with(|m| m.borrow().icons.iter().map(|i| (i.owner, i.uid)).collect())
}

/// An app was asked for that goes by any of `names`. Its number, when it is pinned and so has a tile.
pub fn begin(names: &[String], want: &Want, since: u64, front: isize, known: &HashSet<isize>) -> Option<u32> {
    let pin = pin_of(&super::config::get().dock_pinned, names)?;
    let id = NEXT.replace(NEXT.get().wrapping_add(1));
    let now = util::uptime();
    STARTS.with(|s| {
        let mut s = s.borrow_mut();
        // Asked for again, it goes on as it was seen, and for as long as this one takes.
        let began = s.iter().find(|x| x.pin == pin).map_or(now, |x| x.began);
        s.retain(|x| x.pin != pin);
        s.push(Start { id, pin, want: want.clone(), since, front, known: known.clone(), icons: tray_icons(), began, until: now + PATIENCE });
    });
    Some(id)
}

pub fn any() -> bool {
    STARTS.with(|s| !s.borrow().is_empty())
}

/// It could not be started.
pub fn failed(id: u32) {
    STARTS.with(|s| s.borrow_mut().retain(|x| x.id != id));
    super::with_app(|a| super::gdi::invalidate(a.taskbar.hwnd));
}

/// Watches the program that was started, on a thread of its own, and hears when it ends.
pub fn follow(id: u32, program: std::os::windows::io::OwnedHandle) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::WaitForSingleObject;
    super::spawn("hull-started", move || {
        let wait = Duration::from_secs_f64(PATIENCE).as_millis() as u32;
        if unsafe { WaitForSingleObject(HANDLE(program.as_raw_handle()), wait) } == WAIT_OBJECT_0 {
            super::ui_call(move || STARTS.with(|s| s.borrow_mut().iter_mut().filter(|x| x.id == id).for_each(|x| x.within(ENDED))));
        }
    });
}

impl Start {
    /// It is over this soon at the latest.
    fn within(&mut self, secs: f64) {
        self.until = self.until.min(util::uptime() + secs);
    }

    fn fits(&self, t: &Task, id: Option<&str>) -> bool {
        pins::matches(&self.pin, t.exe.as_deref(), id) || self.want != Want::default() && self.want.fits(t.exe.as_deref(), id)
    }

    /// Whether the program has put a new icon into the tray.
    fn in_tray(&self, icons: &HashSet<(u32, u32)>) -> bool {
        icons.difference(&self.icons).any(|(owner, _)| {
            let pid = util::window_pid(HWND(tray::widen(*owner) as *mut _));
            let exe = util::process_path(pid);
            self.want.exe.is_some() && self.want.fits(exe.as_deref(), None) || opening::started_since(pid, self.since)
        })
    }
}

/// The windows were looked at: what has come is not starting any more. Draws the docks when that changes them.
pub fn weigh(open: &[(Task, Option<String>)], front: HWND) {
    if !any() {
        return;
    }
    let icons = tray_icons();
    let now = util::uptime();
    // A dialog of its own in front counts as the window.
    let root = unsafe { GetAncestor(front, GA_ROOTOWNER) };
    let draw = STARTS.with(|s| {
        let mut s = s.borrow_mut();
        let before = s.len();
        let mut over = HashSet::new();
        for (t, id) in open.iter().filter(|(t, _)| t.pid != std::process::id()) {
            let (k, id) = (t.hwnd.0 as isize, id.as_deref());
            let of: Vec<bool> = s.iter().map(|x| x.fits(t, id)).collect();
            for (i, x) in s.iter_mut().enumerate() {
                let new = !x.known.contains(&k);
                // One of a program that came since, where a starter's app is another: unless it is known to be some other's.
                let its = of[i] || new && !of.contains(&true) && opening::started_since(t.pid, x.since);
                match says(its, new, t.hwnd == front || t.hwnd == root, x.front == k) {
                    Says::Over => _ = over.insert(x.id),
                    Says::Soon => x.within(BEHIND),
                    Says::Nothing => {}
                }
            }
        }
        for x in s.iter_mut().filter(|x| x.in_tray(&icons)) {
            x.within(ICON);
        }
        s.retain(|x| !over.contains(&x.id) && now < x.until);
        s.len() != before || s.iter().any(|x| now - x.began >= QUIET)
    });
    if draw {
        super::with_app(|a| super::gdi::invalidate(a.taskbar.hwnd));
    }
}

/// How long ago the sign for this pin came up, in seconds (None: the app is not starting, or not long enough yet).
pub fn shown(pin: &str) -> Option<f64> {
    let now = util::uptime();
    STARTS.with(|s| s.borrow().iter().find(|x| x.pin == pin && now < x.until).map(|x| now - x.began - QUIET)).filter(|t| *t >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_keeps_to_where_the_bar_will_be() {
        let (mut last, mut far) = (mark(0.0, false).off, 0.0f32);
        for i in 0..200 {
            let m = mark(i as f64 * 0.03, false);
            assert!((m.off - last).abs() < 1.0, "no jump");
            far = far.max(m.off.abs() + m.w / 2.0);
            last = m.off;
        }
        assert!((6.0..=7.5).contains(&far), "as wide as the bar, which is 12: {far}");
        assert_eq!(mark(0.0, false).seen, 0.0, "it fades in");
        assert_eq!(mark(0.1, true), mark(9.0, true), "with reduced motion it stands still");
    }

    #[test]
    fn it_ends_with_the_apps_window_only() {
        assert_eq!(says(true, true, true, false), Says::Over);
        assert_eq!(says(true, true, false, false), Says::Soon, "it opened behind another");
        assert_eq!(says(true, false, true, false), Says::Over, "the window it had came forward");
        assert_eq!(says(true, false, true, true), Says::Nothing, "it was in front all along");
        assert_eq!([says(false, true, true, false), says(true, false, false, false)], [Says::Nothing; 2]);
    }

    #[test]
    fn a_start_is_found_by_any_of_its_names() {
        let pins = [r"C:\Apps\notes.exe".to_string(), "Calc_8!App".into(), "steam://rungameid/1".into()];
        let of = |n: &[&str]| pin_of(&pins, &n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(of(&[r"{6D80}\notes.exe", r"c:\apps\NOTES.exe"]).as_deref(), Some(r"C:\Apps\notes.exe"), "as the pin has it");
        assert_eq!(of(&["calc_8!app"]).as_deref(), Some("Calc_8!App"));
        assert_eq!(of(&["steam://rungameid/2"]), None, "not pinned: no tile to show it on");
        assert_eq!(of(&[]), None);
    }
}
