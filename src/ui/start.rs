//! Windows' Start, when it comes although the Windows key is Hull's.
//!
//! Hull sees to it that a tap of the key does not open Start (`sys::keys`), but it does not hear every tap: while the window in
//! front runs as administrator Windows tells no other program of its keys, a hook that answers late is passed over, and what
//! another program types is not taken for a key. Start then opened, and Hull's search only at the next tap. So Hull hears
//! Start come to the front instead, whatever the reason, closes it and does what the key is there for. (While Start is open
//! Windows lets no other program take the keyboard: every way to ask is refused. So it is closed first, with Esc, which takes it
//! a fifth of a second.) Ctrl+Esc still opens Windows' own, for who wants it.
//!
//! A swipe up from the bottom edge of a touch screen opens Start as well. That one means the dock (see `ui::touch`), never
//! the search: Start goes, and nothing comes in its place. The swipe is not always heard before Start is there, nor always at
//! all (a game that runs as administrator is in front, a flick begins above the edge). So whose doing Start was is asked again
//! once it has gone, and goes by more than the swipe: no Windows key moved, and a finger was what was used last.

use std::cell::Cell;
use std::time::Instant;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{commands, config, with_app};
use crate::sys::{keys, tasks, touchscreen};
use crate::util;

/// How long after a tap Start can still be its doing (ms).
const LATE: i32 = 1500;
/// How long Start has to go before it is asked again, and before Hull's own comes all the same (ms). The second is long: on a
/// busy PC Start takes seconds to come up and hear of it, and what Hull opens over it gets no keyboard.
const EACH: u64 = 280;
const GIVE_UP: u64 = 5000;
/// Nothing is opened in Start's place before this (ms), however fast it went: fingers and keys that are still on their way to
/// Hull come first, as Windows hands out timers last.
const SETTLE: u64 = 40;

thread_local! {
    /// When Start came last and Hull took its place, on the clock of Windows' messages.
    static TOOK: Cell<Option<u32>> = const { Cell::new(None) };
    /// Start is asked to go.
    static GOING: Cell<Option<Going>> = const { Cell::new(None) };
    /// The last tap Hull heard, and whether what it did is open since.
    static RAN: Cell<Option<(u32, bool)>> = const { Cell::new(None) };
    /// When a finger swiped a bar in from the bottom edge, and when one was at that edge at all, on the clock of Windows'
    /// messages: Windows opens Start for the same swipe.
    static SWIPED: Cell<Option<u32>> = const { Cell::new(None) };
    static AT_EDGE: Cell<Option<u32>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
struct Going {
    since: Instant,
    /// When it came, on the clock of Windows' messages.
    came: u32,
    /// How often Esc was sent.
    sent: u32,
    /// Hull's own comes then, unless it was a finger's doing.
    instead: bool,
}

/// How long after such a swipe Start can still be its doing (ms).
const SWIPE: i32 = 2500;

fn now() -> u32 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }
}

/// A swipe up from the bottom edge brought the dock: Start, which Windows opens for it, goes, and nothing comes in its place.
pub fn not_now() {
    SWIPED.set(Some(now()));
}

/// A finger is at the bottom edge, where Windows' swipe for Start begins.
pub fn finger_at_edge() {
    AT_EDGE.set(Some(now()));
}

/// What is known about why Start came. Times as in `answer`.
#[derive(Clone, Copy, Debug, Default)]
struct Signs {
    /// A swipe brought the dock.
    swiped: Option<u32>,
    /// A finger was at the bottom edge.
    edge: Option<u32>,
    /// A Windows key moved, or Start was asked for with other keys.
    key: Option<u32>,
    /// A finger was used last, not the mouse.
    touch: bool,
}

fn signs() -> Signs {
    let touch = config::get().touch;
    let at = now();
    let key = [keys::win_seen(), keys::start_asked()].into_iter().flatten().min_by_key(|t| (at.wrapping_sub(*t) as i32).unsigned_abs());
    Signs { swiped: SWIPED.get(), edge: AT_EDGE.get().filter(|_| touch), key, touch: touch && touchscreen::used_last() }
}

/// Whether a finger's swipe opened the Start that came then. Each sign may be heard a little after it. Pure.
fn by_finger(came: u32, s: Signs) -> bool {
    let near = |t: Option<u32>, late: i32| t.is_some_and(|t| (-(GIVE_UP as i32)..late).contains(&(came.wrapping_sub(t) as i32)));
    near(s.swiped, SWIPE) || !near(s.key, LATE) && (near(s.edge, SWIPE) || s.touch)
}

/// Start is in front only for a swipe, and is about to go: what was in front before still counts.
pub fn only_passes() -> bool {
    is_start(unsafe { GetForegroundWindow() }) && {
        let s = signs();
        by_finger(now(), s) && (command().is_some() || by_finger(now(), Signs { swiped: s.swiped, ..Default::default() }))
    }
}

/// Whether a window is Windows' Start, or the search that is a part of it.
fn is_start(h: HWND) -> bool {
    util::class_name(h) == "Windows.UI.Core.CoreWindow"
        && util::process_path(util::window_pid(h)).is_some_and(|p| ["StartMenuExperienceHost.exe", "SearchHost.exe"].iter().any(|n| util::file_name(&p).eq_ignore_ascii_case(n)))
}

/// The window in front, for what opens over it: with Start there, the one that was used before.
pub fn before() -> HWND {
    let front = unsafe { GetForegroundWindow() };
    if is_start(front) { last_used().unwrap_or_default() } else { front }
}

fn last_used() -> Option<HWND> {
    with_app(|a| a.mru.iter().copied().find(|h| unsafe { IsWindowVisible(*h).as_bool() && !IsIconic(*h).as_bool() })).flatten()
}

/// Whether the pointer is on Explorer's own taskbar, when that is left in its place: a click there opened Start.
fn on_taskbar() -> bool {
    let (x, y) = super::gdi::pointer();
    let top = unsafe { GetAncestor(WindowFromPoint(windows::Win32::Foundation::POINT { x, y }), GA_ROOT) };
    ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&util::class_name(top).as_str())
}

/// What a tap of the Windows key does.
fn command() -> Option<&'static str> {
    commands::bindings(&config::get()).into_iter().find(|b| b.0 == commands::WINKEY).map(|b| b.1)
}

/// Begins to listen (on the UI thread, which hears of it).
pub fn watch() {
    unsafe extern "system" fn on_event(_: HWINEVENTHOOK, _: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, time: u32) {
        if id_object == OBJID_WINDOW.0 && is_start(hwnd) {
            came(time);
        }
    }
    let h = unsafe { SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
    if h.is_invalid() {
        crate::log!("start: cannot tell when Windows' own opens");
    }
}

/// What to do about Start. Times are when it came, when it was asked for with Ctrl+Esc, and the last tap heard with whether what
/// it did is open. Pure.
#[derive(Debug, PartialEq)]
enum Answer {
    /// It was asked for.
    Leave,
    /// The tap was heard, and closed Hull's: Start only has to go.
    Dismiss,
    /// Hull's own comes instead.
    Instead,
}

fn answer(came: u32, asked: Option<u32>, ran: Option<(u32, bool)>) -> Answer {
    let after = |t: u32| (0..LATE).contains(&(came.wrapping_sub(t) as i32));
    match ran {
        _ if asked.is_some_and(after) => Answer::Leave,
        Some((t, false)) if after(t) => Answer::Dismiss,
        _ => Answer::Instead,
    }
}

/// Whether a tap is the one Start came for, which Hull has answered already. Pure.
fn answered(tap: u32, took: Option<u32>) -> bool {
    took.is_some_and(|t| (-30..LATE).contains(&(t.wrapping_sub(tap) as i32)))
}

fn came(time: u32) {
    let signs = signs();
    let finger = by_finger(time, signs);
    let swiped = by_finger(time, Signs { swiped: signs.swiped, ..Default::default() });
    let what = if swiped {
        Answer::Dismiss
    } else {
        if command().is_none() || on_taskbar() {
            return;
        }
        answer(time, keys::start_asked(), RAN.take())
    };
    if what == Answer::Leave {
        return;
    }
    let goes = finger || what == Answer::Dismiss;
    crate::log!("start: Windows' own came to the front, {} ({time}: {signs:?})", if goes { "and goes" } else { "Hull takes its place" });
    TOOK.set(Some(time));
    // It comes to the front twice, its search and then itself: one of them is enough to answer.
    if GOING.get().is_none() {
        GOING.set(Some(Going { since: Instant::now(), came: time, sent: 0, instead: what == Answer::Instead }));
        if finger && !swiped {
            super::touch::unheard();
        }
        go_on();
    }
}

/// Asks Start to go, and once it has opens what the key is there for.
fn go_on() {
    let Some(mut g) = GOING.get() else { return };
    let waited = g.since.elapsed().as_millis() as u64;
    let there = is_start(unsafe { GetForegroundWindow() });
    if there && waited < GIVE_UP || waited < SETTLE {
        // Again when the first was lost on a Start that was not up yet.
        if there && waited >= g.sent as u64 * EACH {
            esc();
            g.sent += 1;
            GOING.set(Some(g));
        }
        unsafe extern "system" fn look(_: HWND, _: u32, timer: usize, _: u32) {
            unsafe {
                let _ = KillTimer(None, timer);
            }
            go_on();
        }
        unsafe {
            SetTimer(None, 0, 10, Some(look));
        }
        return;
    }
    GOING.set(None);
    // What is known now: the swipe can be heard after Start has come, and so can a key.
    let signs = signs();
    let finger = by_finger(g.came, signs);
    crate::log!("start: gone after {waited} ms{}", if finger { ", a finger brought it" } else { "" });
    if !g.instead {
        return;
    }
    if finger {
        if !by_finger(g.came, Signs { swiped: signs.swiped, ..Default::default() }) {
            super::touch::unheard();
        }
        return;
    }
    let Some(id) = command() else { return };
    super::welcome::tried(id);
    if commands::is_open(id) != Some(true) {
        commands::run(id);
    } else if let Some(h) = with_app(|a| a.launcher.open.then_some(a.launcher.hwnd)).flatten() {
        tasks::activate(h);
    }
}

/// Esc, for the window in front, which is Start.
fn esc() {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let key = |up| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_ESCAPE, dwFlags: up, ..Default::default() } } };
    unsafe {
        SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], std::mem::size_of::<INPUT>() as i32);
    }
}

/// Whether the keyboard went to Start just now, which Hull is about to take it back from: nothing closes for that.
pub fn passing() -> bool {
    TOOK.get().is_some_and(|t| now().wrapping_sub(t) < 700) && is_start(unsafe { GetForegroundWindow() })
}

/// The Windows key was tapped, and Hull heard it.
pub fn tapped() {
    let t = keys::tapped_at();
    if keys::mask_failed() {
        crate::log!("keys: Windows did not take the key that keeps Start closed");
    }
    if answered(t, TOOK.take()) {
        return;
    }
    if let Some(id) = command() {
        commands::run(id);
        super::welcome::tried(id);
        RAN.set(Some((t, commands::is_open(id) != Some(false))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_goes_unless_it_was_asked_for() {
        assert_eq!(answer(10_000, None, None), Answer::Instead, "a tap Hull did not hear");
        assert_eq!(answer(10_000, Some(9_800), None), Answer::Leave, "Ctrl+Esc");
        assert_eq!(answer(10_000, Some(2_000), None), Answer::Instead, "asked for long ago");
        assert_eq!(answer(10_000, None, Some((9_900, true))), Answer::Instead, "both came: Hull's stays");
        assert_eq!(answer(10_000, None, Some((9_900, false))), Answer::Dismiss, "the tap closed Hull's");
        assert_eq!(answer(10_000, None, Some((5_000, false))), Answer::Instead);
        // The clock starts again after 49 days.
        assert_eq!(answer(50, Some(u32::MAX - 50), None), Answer::Leave);
    }

    #[test]
    fn a_swipe_is_told_from_a_key_in_whatever_order_they_are_heard() {
        const CAME: u32 = 10_000;
        let none = Signs::default();
        let finger = |s: Signs| by_finger(CAME, s);
        assert!(!finger(none), "nothing points to a finger: a key that was not heard");
        for heard in [9_000, CAME, 10_250] {
            assert!(finger(Signs { swiped: Some(heard), ..none }), "the swipe is heard at {heard}");
            assert!(finger(Signs { edge: Some(heard), ..none }), "no swipe, but a finger at the edge at {heard}");
            for s in [Signs { edge: Some(9_500), key: Some(heard), ..none }, Signs { touch: true, key: Some(heard), ..none }] {
                assert!(!finger(s), "a Windows key at {heard}, such as the touch keyboard's: {s:?}");
            }
        }
        assert!(finger(Signs { touch: true, ..none }), "the fingers are not heard at all");
        assert!(finger(Signs { touch: true, key: Some(5_000), ..none }), "that key was for something else");
        assert!(finger(Signs { swiped: Some(9_800), key: Some(9_900), ..none }), "the dock came: Start is not wanted over it");
        assert!(!finger(Signs { swiped: Some(6_000), edge: Some(6_000), ..none }), "long ago");
        // The clock starts again after 49 days.
        assert!(by_finger(50, Signs { swiped: Some(u32::MAX - 50), ..none }) && by_finger(u32::MAX - 50, Signs { swiped: Some(50), ..none }));
    }

    #[test]
    fn one_tap_is_answered_once() {
        assert!(answered(9_950, Some(10_000)), "heard late, after Start came");
        assert!(!answered(10_400, Some(10_000)), "the next tap closes it");
        assert!(!answered(9_950, None));
    }
}
