//! Fingers on Hull's own windows, and swipes in from the screen's edges.
//!
//! Windows turns a finger into a mouse for windows that do not ask for it: a tap is a click, and that is all it is good for.
//! A list does not follow the finger, a slider goes only after it has let go, the pointer stays behind where the finger was
//! and holds an auto-hidden bar out. So Hull takes the fingers itself, before its windows hear of them, and tells the windows
//! what a mouse would have done:
//!
//! - a **tap** is a click, on the nearest thing when it falls just beside one;
//! - a finger that **stays** is a right click; going on from there it drags what can be moved. (On the dock and the bar only then:
//!   a brush of the thumb must not rearrange them);
//! - a finger that **moves** scrolls a list, which goes on when it is let go of, turns a page, or moves a slider.
//!
//! What a window makes of a finger is its own `feel`, asked where the finger lands. A window that has none (the shelf, whose
//! files are dragged into other programs) keeps Windows' way.
//!
//! The mouse stays as it is. While a finger was the last thing used, `at` is where the pointer is said to be, and nothing
//! lights up or explains itself for a pointer that only seems to rest there.
//!
//! A swipe in from the edge a hidden bar is on brings it out, also the dock over a full-screen app or game (`swiped`). These are
//! heard wherever they are made, see `sys::touchscreen`. The bar goes when nobody has touched it for a few seconds, or at a
//! touch of anything else. The game keeps the keyboard and is never told.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::Input::Pointer::GetPointerType;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim;
use super::config::{self, Edge};
use super::draw::R;
use super::{App, gdi, with_app};
use crate::sys::touchscreen::{Heard, Side};
use crate::util;

/// What a finger that moves does, along one direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Does {
    Nothing,
    /// The list or the pages follow it.
    Scroll,
    /// What it landed on goes with it, as with the button held.
    Drag,
    /// One step of a wheel: the next month, or the one before.
    Step,
    /// The notification under it goes with it, and off the list.
    Card,
    /// The banner goes.
    Banner,
    /// Towards this edge, the bar goes back to where it was hidden.
    Away(Edge),
}

/// What a finger that stays where it landed does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    Nothing,
    /// A right click.
    Menu,
    /// A right click, and moving on from there drags it.
    MenuOrDrag,
    /// It is taken, to drag.
    Drag,
    /// As if the pointer rested on it.
    Look,
}

/// What a window makes of a finger that lands at one place.
#[derive(Clone, Copy, Debug)]
pub struct Feel {
    pub across: Does,
    pub along: Does,
    pub hold: Hold,
    /// How far a notch of a wheel scrolls here (DIPs), to each side and up and down: the list goes as far as the finger.
    pub notch: (f32, f32),
    /// What is under the finger lights up as it lands.
    pub lights: bool,
    /// A second tap soon after is a double click.
    pub twice: bool,
}

impl Feel {
    /// Taps alone.
    pub fn taps() -> Feel {
        Feel { across: Does::Nothing, along: Does::Nothing, hold: Hold::Nothing, notch: (1.0, 1.0), lights: true, twice: false }
    }

    /// A list that goes up and down, `notch` DIPs with a notch of the wheel.
    pub fn list(notch: f32) -> Feel {
        Feel { along: Does::Scroll, notch: (1.0, notch), lights: false, ..Feel::taps() }
    }

    /// What is under it goes with it at once.
    pub fn drags() -> Feel {
        Feel { across: Does::Drag, along: Does::Drag, lights: false, ..Feel::taps() }
    }

    pub fn held(self, hold: Hold) -> Feel {
        Feel { hold, ..self }
    }
}

/// A finger moves less than this (DIPs) as long as it is only down: a thumb rolls a little.
const STILL: f32 = 9.0;
/// And, having stayed long enough for a menu, less than this before it drags.
const STILL_HELD: f32 = 16.0;
const HOLD_MS: u32 = 480;
/// A tap this near something (DIPs) is meant for it.
const BESIDE: f32 = 12.0;
/// How fast a list let go of slows down (a second), and when it stands (pixels a second).
const FRICTION: f32 = 2.8;
const STANDS: f32 = 40.0;
/// A finger slower than this as it lifts lets go of the list where it is.
const THROWN: f32 = 180.0;
/// How long a bar that was swiped in stays when nobody touches it.
const STAYS: Duration = Duration::from_millis(4000);
/// How much larger what a finger opens is drawn.
const LARGER: f32 = 1.25;

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Down where it landed.
    Down,
    /// Down for long enough: its menu is open, or what it is on is shown.
    Held,
    Dragging,
    Scrolling { across: bool },
    /// A notification goes with it.
    Card,
    /// What it did is done; it only has to lift.
    Spent,
}

#[derive(Clone, Debug)]
struct Finger {
    id: u32,
    hwnd: HWND,
    from: (i32, i32),
    at: (i32, i32),
    feel: Feel,
    state: State,
    /// Pixels to a DIP of its window.
    scale: f32,
    /// Where it was lately, for how fast it is.
    trail: Vec<(f64, (i32, i32))>,
    /// The part of a wheel's step that is left over.
    rest: f32,
}

/// A list that goes on by itself.
#[derive(Clone, Copy, Debug)]
struct Glide {
    hwnd: HWND,
    at: (i32, i32),
    /// Pixels a second, and steps of a wheel (120 a notch) to a pixel.
    v: f32,
    steps: f32,
    last: f64,
    rest: f32,
}

/// A bar that was swiped in.
#[derive(Clone, Copy, Debug)]
struct Out {
    screen: RECT,
    edge: Edge,
    until: Instant,
}

thread_local! {
    static FINGER: RefCell<Option<Finger>> = const { RefCell::new(None) };
    /// Others that landed on Hull meanwhile: they do nothing, and nobody hears of them.
    static MORE: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// Where the pointer is said to be: a finger was used last (`None`: the mouse).
    static AT: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    /// Where the real one was when it was looked at last.
    static MOUSE: Cell<(i32, i32)> = const { Cell::new((i32::MIN, 0)) };
    static HOLD: Cell<usize> = const { Cell::new(0) };
    static GLIDE: Cell<Option<Glide>> = const { Cell::new(None) };
    /// The last tap: when, where, on which window.
    static TAPPED: Cell<Option<(Instant, (i32, i32), isize)>> = const { Cell::new(None) };
    static OUT: Cell<Option<Out>> = const { Cell::new(None) };
    static OUT_TIMER: Cell<usize> = const { Cell::new(0) };
    /// The window the touch keyboard is up for.
    static KEYBOARD: Cell<Option<isize>> = const { Cell::new(None) };
    static KEYBOARD_TIMER: Cell<usize> = const { Cell::new(0) };
    /// The windows drawn larger than usual, and how much.
    static ZOOMS: RefCell<Vec<(isize, f32)>> = const { RefCell::new(Vec::new()) };
}

// -------------------------------------------------------------------------------------------------------- what others ask

/// Where the finger that was used last is, or was: the pointer, as long as the mouse has not moved since.
pub fn at() -> Option<(i32, i32)> {
    let at = AT.get()?;
    // The mouse went somewhere over another program's window, of which nobody tells Hull.
    if !down() && MOUSE.get() != mouse() {
        AT.set(None);
        return None;
    }
    Some(at)
}

/// Where the real pointer is.
fn mouse() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// Whether a finger was used last.
pub fn used() -> bool {
    at().is_some()
}

/// Whether a finger is on one of Hull's windows now.
pub fn down() -> bool {
    FINGER.with(|f| f.try_borrow().map_or(true, |f| f.is_some()))
}

/// Whether what scrolls now follows a finger, or goes on from one: it is not smoothed once more.
pub fn scrolls() -> bool {
    SCROLLS.get()
}

thread_local! {
    static SCROLLS: Cell<bool> = const { Cell::new(false) };
}

/// Room for a finger around a small button.
pub fn roomy(r: R) -> R {
    if used() { r.inset(-8.0) } else { r }
}

/// The pointer as the auto-hidden bars see it: where a finger is; at the edge a bar was swiped in from; and nowhere once a
/// finger has lifted, as nothing rests there. `None`: the mouse's.
pub fn for_bars() -> Option<(i32, i32)> {
    if let Some(p) = AT.get().filter(|_| down()) {
        return Some(p);
    }
    if let Some(o) = OUT.get() {
        let s = o.screen;
        return Some(match o.edge {
            Edge::Top => ((s.left + s.right) / 2, s.top),
            Edge::Bottom => ((s.left + s.right) / 2, s.bottom - 1),
            Edge::Left => (s.left, (s.top + s.bottom) / 2),
            Edge::Right => (s.right - 1, (s.top + s.bottom) / 2),
        });
    }
    // In the middle of the screen it was on: at no edge.
    at().map(|(x, y)| {
        let s = gdi::monitor_at(x, y);
        ((s.left + s.right) / 2, (s.top + s.bottom) / 2)
    })
}

// ------------------------------------------------------------------------------------------------------------------- sizes

/// How much larger panels are drawn now, by the settings. Pure.
fn larger(c: &config::Config, by_finger: bool) -> f32 {
    match c.touch_size.as_str() {
        "always" => LARGER,
        "touch" if by_finger && c.touch => LARGER,
        _ => 1.0,
    }
}

/// A panel `high` DIPs is about to open: larger when a finger asked for it, if it fits on the screen.
pub fn fit(hwnd: HWND) {
    let z = larger(&config::get(), used());
    with_app(|a| {
        let room = |h: HWND| {
            let s = gdi::monitor_of(h);
            let k = gdi::dpi(h) as f32 / 96.0;
            ((s.right - s.left) as f32 / k, (s.bottom - s.top) as f32 / k)
        };
        let (surf, need) = if hwnd == a.launcher.hwnd {
            (&mut a.launcher.surf, super::launcher::SIZE)
        } else if hwnd == a.quick.hwnd {
            (&mut a.quick.surf, (400.0, 480.0))
        } else if hwnd == a.notif.panel {
            (&mut a.notif.surf, (420.0, 400.0))
        } else if hwnd == a.calendar.hwnd {
            (&mut a.calendar.surf, (320.0, 480.0))
        } else if hwnd == a.clip.hwnd {
            (&mut a.clip.surf, (860.0, 600.0))
        } else if hwnd == a.power.hwnd {
            (&mut a.power.surf, (420.0, 400.0))
        } else if hwnd == a.menu.hwnd {
            (&mut a.menu.surf, (320.0, 420.0))
        } else if hwnd == a.topbar.flyout.hwnd {
            (&mut a.topbar.flyout.surf, (240.0, 300.0))
        } else {
            return;
        };
        let (w, h) = room(hwnd);
        let z = z.min((w / need.0).min(h / need.1)).max(1.0);
        surf.set_zoom(z);
        ZOOMS.with(|v| {
            let mut v = v.borrow_mut();
            v.retain(|x| x.0 != hwnd.0 as isize);
            if z != 1.0 {
                v.push((hwnd.0 as isize, z));
            }
        });
    });
}

/// How much larger than usual a window is drawn.
pub fn zoom_of(hwnd: HWND) -> f32 {
    ZOOMS.with(|v| v.borrow().iter().find(|x| x.0 == hwnd.0 as isize).map_or(1.0, |x| x.1))
}

// -------------------------------------------------------------------------------------------------------- Hull's windows

#[derive(Clone, Copy, Debug, PartialEq)]
enum Who {
    Dock,
    Bar,
    Tray,
    Island,
    Launcher,
    Quick,
    Notif,
    Calendar,
    Clip,
    Menu,
    Power,
    Overview,
    Switcher,
    Peek,
    Toast,
    Osd,
    Snap,
    Welcome,
    Update,
    Settings,
    Grab,
    Edge,
}

fn who(a: &App, h: HWND) -> Option<Who> {
    let all = [
        (a.topbar.flyout.hwnd, Who::Tray),
        (a.island.hwnd, Who::Island),
        (a.launcher.hwnd, Who::Launcher),
        (a.quick.hwnd, Who::Quick),
        (a.notif.panel, Who::Notif),
        (a.calendar.hwnd, Who::Calendar),
        (a.clip.hwnd, Who::Clip),
        (a.menu.hwnd, Who::Menu),
        (a.power.hwnd, Who::Power),
        (a.overview.hwnd, Who::Overview),
        (a.switcher.hwnd, Who::Switcher),
        (a.peek.hwnd, Who::Peek),
        (a.toast.hwnd, Who::Toast),
        (a.osd.hwnd, Who::Osd),
        (a.snap.hwnd, Who::Snap),
        (a.welcome.hwnd, Who::Welcome),
        (a.update.hwnd, Who::Update),
        (a.settings.hwnd, Who::Settings),
    ];
    if a.taskbar.views.iter().any(|v| v.hwnd == h) {
        return Some(Who::Dock);
    }
    if a.topbar.views.iter().any(|v| v.hwnd == h) {
        return Some(Who::Bar);
    }
    all.into_iter().find(|w| w.0 == h).map(|w| w.1)
}

fn who_is(h: HWND) -> Option<Who> {
    with_app(|a| who(a, h)).flatten().or_else(|| match util::class_name(h).as_str() {
        "HullEdge" => Some(Who::Edge),
        super::grab::CLASS => Some(Who::Grab),
        _ => None,
    })
}

/// What a finger does at (`x`, `y`) in a window's pixels. `None`: Windows makes a mouse of it.
fn feel(h: HWND, who: Who, x: i32, y: i32) -> Option<Feel> {
    match who {
        Who::Dock => super::taskbar::feel(h, x, y),
        Who::Bar => super::topbar::feel(h, x, y),
        Who::Tray => Some(Feel { twice: true, ..Feel::taps().held(Hold::Menu) }),
        Who::Island => Some(Feel::taps().held(Hold::MenuOrDrag)),
        Who::Launcher => Some(super::launcher::feel(x, y)),
        Who::Quick => Some(super::quick::feel(x, y)),
        Who::Notif => Some(super::notif::feel(x, y)),
        Who::Calendar => Some(Feel { across: Does::Step, ..Feel::taps() }),
        Who::Clip => Some(super::clipboard::feel(x)),
        Who::Settings => Some(super::settings::feel(x, y)),
        Who::Toast => Some(Feel { across: Does::Banner, along: Does::Banner, ..Feel::taps() }.held(Hold::Menu)),
        Who::Peek | Who::Grab => Some(Feel::drags()),
        Who::Menu | Who::Power | Who::Overview | Who::Switcher | Who::Snap | Who::Welcome | Who::Update | Who::Osd | Who::Edge => Some(Feel::taps()),
    }
}

/// Whether there is something to press at a place.
fn on(h: HWND, who: Who, x: i32, y: i32) -> bool {
    match who {
        Who::Dock => super::taskbar::on(h, x, y),
        Who::Bar => super::topbar::on(h, x, y),
        Who::Tray => super::topbar::on_tray(x, y),
        Who::Launcher => super::launcher::on(x, y),
        Who::Quick => super::quick::on(x, y),
        Who::Calendar => super::calendar::on(x, y),
        Who::Menu => super::menu::on(x, y),
        Who::Power => super::power_menu::on(x, y),
        Who::Settings => super::settings::on(x, y),
        // All of it is, or beside things is a place of its own.
        _ => true,
    }
}

/// The nearest place to (`x`, `y`) that is on something, no more than `far` away; else the place itself. Pure.
fn aim((x, y): (i32, i32), far: f32, on: impl Fn(i32, i32) -> bool) -> (i32, i32) {
    if on(x, y) {
        return (x, y);
    }
    const WAYS: [(f32, f32); 8] = [(0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0), (-0.7, -0.7), (0.7, -0.7), (-0.7, 0.7), (0.7, 0.7)];
    for part in [0.34, 0.67, 1.0] {
        for (dx, dy) in WAYS {
            let p = (x + (dx * far * part).round() as i32, y + (dy * far * part).round() as i32);
            if on(p.0, p.1) {
                return p;
            }
        }
    }
    (x, y)
}

// ----------------------------------------------------------------------------------------------------------- the messages

/// WM_MOUSELEAVE.
const LEAVE: u32 = 0x02A3;
/// Marks a mouse message that Windows made of a finger or a pen.
const MADE_OF_TOUCH: usize = 0xFF51_5700;

/// A message of the UI thread, before its window gets it. True: it was a finger's, and is answered.
pub fn pre_translate(m: &MSG) -> bool {
    match m.message {
        WM_MOUSEMOVE | WM_NCMOUSEMOVE => {
            // A mouse that lies still says nothing while the controller is used.
            let lies = super::pad::live() && !mouse_went();
            mouse_moved();
            lies
        }
        // The mouse is not on the window a finger is on (or the controller), and Windows says so.
        LEAVE => super::pad::rests_on(m.hwnd) || FINGER.with(|f| f.borrow().as_ref().is_some_and(|f| f.hwnd == m.hwnd)),
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED => pointer(m.hwnd, m.message, m.wParam.0, util::lparam_point(m.lParam)),
        _ => false,
    }
}

/// The mouse moved over one of Hull's windows. When it really did, it is the pointer again.
fn mouse_moved() {
    let p = mouse();
    if MOUSE.replace(p) == p {
        // A window opened or moved under it, or went.
        return;
    }
    if unsafe { GetMessageExtraInfo() }.0 as usize & 0xFFFF_FF00 == MADE_OF_TOUCH {
        AT.set(Some(p));
    } else if !down() {
        AT.set(None);
    }
}

fn is_finger(id: u32) -> bool {
    let mut t = POINTER_INPUT_TYPE::default();
    unsafe { GetPointerType(id, &mut t) }.is_ok() && t == PT_TOUCH
}

/// POINTER_MESSAGE_FLAG_PRIMARY: no other finger was down when this one landed.
const PRIMARY: usize = 0x2000;

fn pointer(hwnd: HWND, msg: u32, wparam: usize, at: (i32, i32)) -> bool {
    let id = (wparam & 0xFFFF) as u32;
    if msg == WM_POINTERDOWN && (wparam >> 16) & PRIMARY != 0 {
        // One that was never told to have lifted (its window went meanwhile) is not waited for.
        if FINGER.with(|f| f.borrow().is_some()) {
            lost();
        }
        MORE.with(|m| m.borrow_mut().clear());
    }
    let first = FINGER.with(|f| f.borrow().as_ref().map(|f| f.id));
    match msg {
        WM_POINTERDOWN => {
            if !config::get().touch || !is_finger(id) {
                return false;
            }
            if first.is_some() {
                MORE.with(|m| m.borrow_mut().push(id));
                return true;
            }
            landed_on(hwnd, id, at)
        }
        _ if first == Some(id) => {
            match msg {
                WM_POINTERUPDATE => moved(at),
                WM_POINTERUP => lifted(at),
                // Windows took it (a swipe from an edge that turned out to be its own).
                _ => lost(),
            }
            true
        }
        _ => MORE.with(|m| {
            let mut m = m.borrow_mut();
            let Some(i) = m.iter().position(|x| *x == id) else { return false };
            if msg != WM_POINTERUPDATE {
                m.remove(i);
            }
            true
        }),
    }
}

/// Sends a window what a mouse would have, at a place on the screen.
fn tell(hwnd: HWND, msg: u32, at: (i32, i32)) {
    AT.set(Some(at));
    let mut p = POINT { x: at.0, y: at.1 };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut p);
        SendMessageW(hwnd, msg, Some(WPARAM(0)), Some(point(p.x, p.y)));
    }
}

fn point(x: i32, y: i32) -> LPARAM {
    LPARAM(util::makelong(x as i16 as u16, y as i16 as u16) as i32 as isize)
}

// The controller (see `pad`) is a pointer of the same kind: it is said to be somewhere, and the mouse stays where it is.

/// The controller is used, and the pointer said to be here, until the mouse moves.
pub fn by_pad(at: (i32, i32)) {
    remember_mouse();
    AT.set(Some(at));
}

/// Nothing is said to be anywhere any more.
pub fn forget() {
    AT.set(None);
}

/// Whether the mouse moved since it was looked at last.
pub fn mouse_went() -> bool {
    MOUSE.get() != mouse()
}

/// Sends a window what a mouse would have. `local`: the same place in the window, which may still be on its way there.
pub fn say(hwnd: HWND, msg: u32, at: (i32, i32), local: (i32, i32)) {
    AT.set(Some(at));
    unsafe {
        SendMessageW(hwnd, msg, Some(WPARAM(0)), Some(point(local.0, local.1)));
    }
}

/// Nothing is under the pointer any more.
pub fn leave(hwnd: HWND) {
    unsafe {
        SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(point(-1, -1)));
        SendMessageW(hwnd, LEAVE, None, None);
    }
}

fn client(hwnd: HWND, at: (i32, i32)) -> (i32, i32) {
    let mut p = POINT { x: at.0, y: at.1 };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut p);
    }
    (p.x, p.y)
}

fn hold_timer(on: bool) {
    unsafe extern "system" fn over(_: HWND, _: u32, _: usize, _: u32) {
        hold_timer(false);
        held();
    }
    unsafe {
        let was = HOLD.replace(0);
        if was != 0 {
            let _ = KillTimer(None, was);
        }
        if on {
            HOLD.set(SetTimer(None, 0, HOLD_MS, Some(over)));
        }
    }
}

// ------------------------------------------------------------------------------------------------------------- one finger

fn landed_on(hwnd: HWND, id: u32, at: (i32, i32)) -> bool {
    let Some(who) = who_is(hwnd) else { return false };
    let (x, y) = client(hwnd, at);
    let Some(mut feel) = feel(hwnd, who, x, y) else { return false };
    AT.set(Some(at));
    remember_mouse();
    // A list that is still going stands, and that is all this touch does (but it can be pushed on).
    let caught = GLIDE.take().is_some_and(|g| g.hwnd == hwnd);
    if caught {
        feel.hold = Hold::Nothing;
    }
    if matches!(who, Who::Dock | Who::Bar) {
        stay();
    }
    if who == Who::Edge {
        // The strip at the edge of a hidden bar.
        let c = config::get();
        let s = gdi::monitor_at(at.0, at.1);
        for e in [c.dock_edge, c.bar_edge] {
            if near_edge(at, &s, e, 3) {
                swiped(side_of(e), s);
            }
        }
    }
    let scale = gdi::dpi(hwnd) as f32 / 96.0;
    let state = if caught || who == Who::Edge { State::Spent } else { State::Down };
    FINGER.with(|f| *f.borrow_mut() = Some(Finger { id, hwnd, from: at, at, feel, state, scale, trail: vec![(now(), at)], rest: 0.0 }));
    if state == State::Down {
        if feel.lights {
            tell(hwnd, WM_MOUSEMOVE, at);
        }
        hold_timer(feel.hold != Hold::Nothing);
    } else if caught {
        FINGER.with(|f| f.borrow_mut().as_mut().unwrap().state = State::Scrolling { across: false });
    }
    true
}

fn now() -> f64 {
    util::uptime()
}

/// The pointer was put where it is by Hull, for a finger: that is not the mouse being used.
pub fn remember_mouse() {
    MOUSE.set(mouse());
}

/// What a finger that has gone `d` pixels from where it landed begins to do; `None`: it has not moved yet. Pure.
fn begins(d: (i32, i32), scale: f32, feel: &Feel) -> Option<(Does, bool)> {
    let (dx, dy) = (d.0 as f32, d.1 as f32);
    if dx.hypot(dy) < STILL * scale {
        return None;
    }
    let across = dx.abs() > dy.abs();
    Some((if across { feel.across } else { feel.along }, across))
}

fn moved(at: (i32, i32)) {
    let Some(mut f) = FINGER.with(|f| f.borrow_mut().take()) else { return };
    let was = std::mem::replace(&mut f.at, at);
    let t = now();
    f.trail.push((t, at));
    f.trail.retain(|p| t - p.0 < 0.1);
    // Put back at once: what it does may ask whether a finger is down.
    let keep = |f: &Finger| FINGER.with(|x| *x.borrow_mut() = Some(f.clone()));
    keep(&f);
    let d = (at.0 - f.from.0, at.1 - f.from.1);
    match f.state {
        State::Down => {
            let Some((does, across)) = begins(d, f.scale, &f.feel) else { return };
            hold_timer(false);
            if f.feel.lights && does != Does::Drag {
                leave(f.hwnd);
            }
            f.state = match does {
                Does::Nothing => State::Spent,
                Does::Scroll => State::Scrolling { across },
                Does::Drag => State::Dragging,
                Does::Card => State::Card,
                Does::Step | Does::Banner | Does::Away(_) => State::Spent,
            };
            keep(&f);
            match does {
                Does::Drag => {
                    tell(f.hwnd, WM_LBUTTONDOWN, f.from);
                    tell(f.hwnd, WM_MOUSEMOVE, at);
                }
                // From where it is now: the list does not jump by what it took to be sure.
                Does::Scroll => AT.set(Some(at)),
                Does::Step => wheel(f.hwnd, false, if d.0 < 0 { -120 } else { 120 }, f.from),
                Does::Banner => super::popup::away(),
                Does::Away(e) if towards(d, e) => put_away(),
                Does::Card => super::notif::carry(client(f.hwnd, f.from), d.0 as f32 / f.scale),
                _ => {}
            }
        }
        State::Held if f.feel.hold == Hold::MenuOrDrag && (d.0 as f32).hypot(d.1 as f32) >= STILL_HELD * f.scale => {
            super::menu::close();
            f.state = State::Dragging;
            keep(&f);
            tell(f.hwnd, WM_LBUTTONDOWN, f.from);
            tell(f.hwnd, WM_MOUSEMOVE, at);
        }
        State::Dragging => tell(f.hwnd, WM_MOUSEMOVE, at),
        State::Scrolling { across } => {
            AT.set(Some(at));
            let by = if across { -(at.0 - was.0) } else { at.1 - was.1 } as f32;
            let whole = steps(by * per_pixel(&f, across), &mut f.rest);
            keep(&f);
            if whole != 0 {
                wheel(f.hwnd, across, whole, f.from);
            }
        }
        State::Card => {
            AT.set(Some(at));
            super::notif::carry(client(f.hwnd, f.from), d.0 as f32 / f.scale);
        }
        State::Held | State::Spent => {}
    }
}

/// Whether it went towards an edge. Pure.
fn towards((dx, dy): (i32, i32), e: Edge) -> bool {
    match e {
        Edge::Top => dy < 0,
        Edge::Bottom => dy > 0,
        Edge::Left => dx < 0,
        Edge::Right => dx > 0,
    }
}

/// A wheel's steps (120 a notch) for a pixel.
fn per_pixel(f: &Finger, across: bool) -> f32 {
    let notch = if across { f.feel.notch.0 } else { f.feel.notch.1 };
    120.0 / notch.max(1.0) / (f.scale * zoom_of(f.hwnd))
}

/// The whole steps in `by` and what was left over. Never just a notch: that is a wheel's, and goes another way. Pure.
fn steps(by: f32, rest: &mut f32) -> i32 {
    let sum = by + *rest;
    let whole = match sum.trunc() as i32 {
        n if n != 0 && n % 120 == 0 => n - n.signum(),
        n => n,
    };
    *rest = sum - whole as f32;
    whole
}

pub fn wheel(hwnd: HWND, across: bool, by: i32, at: (i32, i32)) {
    SCROLLS.set(true);
    unsafe {
        SendMessageW(hwnd, if across { WM_MOUSEHWHEEL } else { WM_MOUSEWHEEL }, Some(WPARAM((util::makelong(0, by.clamp(-32000, 32000) as i16 as u16)) as usize)), Some(point(at.0, at.1)));
    }
    SCROLLS.set(false);
}

/// It stayed where it landed.
fn held() {
    let Some(f) = FINGER.with(|f| {
        let mut f = f.borrow_mut();
        let f = f.as_mut().filter(|f| f.state == State::Down)?;
        f.state = if f.feel.hold == Hold::Drag { State::Dragging } else { State::Held };
        Some(f.clone())
    }) else {
        return;
    };
    let at = aimed(&f);
    match f.feel.hold {
        Hold::Menu | Hold::MenuOrDrag => {
            tell(f.hwnd, WM_RBUTTONDOWN, at);
            tell(f.hwnd, WM_RBUTTONUP, at);
        }
        Hold::Drag => tell(f.hwnd, WM_LBUTTONDOWN, f.from),
        Hold::Look => tell(f.hwnd, WM_MOUSEMOVE, at),
        Hold::Nothing => {}
    }
}

/// Where a tap of it is meant for, on the screen.
fn aimed(f: &Finger) -> (i32, i32) {
    let Some(who) = who_is(f.hwnd) else { return f.from };
    let (x, y) = client(f.hwnd, f.from);
    let p = aim((x, y), BESIDE * f.scale, |x, y| on(f.hwnd, who, x, y));
    (f.from.0 + p.0 - x, f.from.1 + p.1 - y)
}

/// How fast it is as it lifts, in pixels a second. Pure.
fn speed(trail: &[(f64, (i32, i32))], now: f64) -> (f32, f32) {
    // It stood before it lifted.
    let (Some(a), Some(b)) = (trail.first(), trail.last()) else { return (0.0, 0.0) };
    let t = (b.0 - a.0) as f32;
    if t < 0.008 || now - b.0 > 0.05 {
        return (0.0, 0.0);
    }
    ((b.1.0 - a.1.0) as f32 / t, (b.1.1 - a.1.1) as f32 / t)
}

fn lifted(at: (i32, i32)) {
    hold_timer(false);
    // Its last way, when it was not told of on its own.
    if FINGER.with(|f| f.borrow().as_ref().is_some_and(|f| f.at != at)) {
        moved(at);
    }
    let Some(f) = FINGER.with(|f| f.borrow().clone()) else { return };
    let v = speed(&f.trail, now());
    match f.state {
        State::Down => tap(&f),
        State::Dragging => {
            tell(f.hwnd, WM_LBUTTONUP, at);
            typing(f.hwnd, f.from);
        }
        State::Scrolling { across: false } if v.1.abs() > THROWN && !anim::reduced() => {
            GLIDE.set(Some(Glide { hwnd: f.hwnd, at: f.from, v: v.1, steps: per_pixel(&f, false), last: now(), rest: f.rest }));
            anim::frame(f.hwnd);
        }
        State::Card => super::notif::let_go(v.0 / f.scale),
        _ => {}
    }
    FINGER.with(|x| *x.borrow_mut() = None);
    // Unless what it landed on is to be read, nothing is under the pointer now. (A menu that opened has its own light.)
    let reads = f.state == State::Held && f.feel.hold == Hold::Look || f.state == State::Down && super::settings::explains();
    if !reads {
        leave(f.hwnd);
    }
    if with_app(|a| matches!(who(a, f.hwnd), Some(Who::Dock | Who::Bar))).unwrap_or(false) {
        stay();
    }
}

/// Windows took the finger away.
fn lost() {
    hold_timer(false);
    let Some(f) = FINGER.with(|f| f.borrow_mut().take()) else { return };
    match f.state {
        State::Dragging => {
            // Back to where it came from: that moves nothing.
            super::itemdrag::let_go();
            tell(f.hwnd, WM_LBUTTONUP, (-32000, -32000));
            AT.set(Some(f.at));
        }
        State::Card => super::notif::let_go(0.0),
        _ => {}
    }
    leave(f.hwnd);
}

fn tap(f: &Finger) {
    let at = aimed(f);
    let twice = f.feel.twice
        && TAPPED.take().is_some_and(|(t, p, h)| {
            h == f.hwnd.0 as isize && t.elapsed().as_millis() < unsafe { GetDoubleClickTime() } as u128 && ((p.0 - at.0) as f32).hypot((p.1 - at.1) as f32) < 2.0 * STILL * f.scale
        });
    TAPPED.set((!twice).then(|| (Instant::now(), at, f.hwnd.0 as isize)));
    tell(f.hwnd, WM_MOUSEMOVE, at);
    // A window that comes to the front by a click.
    if who_is(f.hwnd) == Some(Who::Settings) && unsafe { GetForegroundWindow() } != f.hwnd {
        crate::sys::tasks::activate(f.hwnd);
    }
    tell(f.hwnd, if twice { WM_LBUTTONDBLCLK } else { WM_LBUTTONDOWN }, at);
    tell(f.hwnd, WM_LBUTTONUP, at);
    typing(f.hwnd, at);
}

/// The next frame of a list that goes on by itself.
pub fn glide() {
    let Some(mut g) = GLIDE.take() else { return };
    if !gdi::visible(g.hwnd) {
        return;
    }
    let t = now();
    let dt = (t - g.last).clamp(0.0, 0.05) as f32;
    let by = coasts(&mut g.v, dt);
    g.last = t;
    let whole = steps(by * g.steps, &mut g.rest);
    if whole != 0 {
        wheel(g.hwnd, false, whole, g.at);
    }
    if g.v.abs() > STANDS {
        GLIDE.set(Some(g));
        anim::frame(g.hwnd);
    }
}

/// How far something let go of at `v` goes in `dt` seconds, slowing down. Pure.
fn coasts(v: &mut f32, dt: f32) -> f32 {
    let was = *v;
    *v *= (-FRICTION * dt).exp();
    (was - *v) / FRICTION
}

// ----------------------------------------------------------------------------------------------------- the touch keyboard

/// Whether what was tapped is typed into.
fn types(h: HWND, at: (i32, i32)) -> bool {
    let (x, y) = client(h, at);
    let up = KEYBOARD.get() == Some(h.0 as isize);
    match who_is(h) {
        Some(Who::Launcher) => super::launcher::is_open() && (up || super::launcher::in_box(x, y)),
        Some(Who::Clip) => super::clipboard::is_open() && (up || super::clipboard::in_box(x, y)),
        Some(Who::Quick) => super::quick::typing(),
        Some(Who::Calendar) => super::calendar::typing(),
        Some(Who::Settings) => super::settings::typing(),
        _ => false,
    }
}

/// After a tap: a text field has Windows' touch keyboard, which goes when the field does.
fn typing(h: HWND, at: (i32, i32)) {
    if !config::get().touch_keyboard {
        return;
    }
    let up = KEYBOARD.get();
    if types(h, at) {
        if up != Some(h.0 as isize) && crate::sys::osk::show(h) {
            KEYBOARD.set(Some(h.0 as isize));
            super::launcher::over_keyboard();
            watch_keyboard(true);
        }
    } else if let Some(was) = up {
        crate::sys::osk::hide(HWND(was as *mut _));
        KEYBOARD.set(None);
        watch_keyboard(false);
    }
}

fn watch_keyboard(on: bool) {
    unsafe extern "system" fn look(_: HWND, _: u32, _: usize, _: u32) {
        let Some(h) = KEYBOARD.get().map(|h| HWND(h as *mut _)) else { return watch_keyboard(false) };
        let still = match who_is(h) {
            Some(Who::Launcher) => super::launcher::is_open(),
            Some(Who::Clip) => super::clipboard::is_open(),
            _ => types(h, (0, 0)),
        };
        if !still {
            crate::sys::osk::hide(h);
            KEYBOARD.set(None);
            watch_keyboard(false);
        }
    }
    unsafe {
        let was = KEYBOARD_TIMER.replace(0);
        if was != 0 {
            let _ = KillTimer(None, was);
        }
        if on {
            KEYBOARD_TIMER.set(SetTimer(None, 0, 200, Some(look)));
        }
    }
}

// ------------------------------------------------------------------------------------------- swipes in from the screen's edges

fn side_of(e: Edge) -> Side {
    match e {
        Edge::Top => Side::Top,
        Edge::Bottom => Side::Bottom,
        Edge::Left => Side::Left,
        Edge::Right => Side::Right,
    }
}

fn near_edge((x, y): (i32, i32), s: &RECT, e: Edge, d: i32) -> bool {
    match e {
        Edge::Top => y < s.top + d,
        Edge::Bottom => y >= s.bottom - d,
        Edge::Left => x < s.left + d,
        Edge::Right => x >= s.right - d,
    }
}

/// What the fingers did on a touch screen, wherever.
pub fn on_screen(h: Heard, screen: RECT) {
    if !config::get().touch {
        return;
    }
    match h {
        Heard::Landed(x, y) => {
            if near_edge((x, y), &screen, Edge::Bottom, (screen.bottom - screen.top) / 20) {
                super::start::finger_at_edge();
            }
            landed(x, y);
        }
        Heard::Swiped(s) => _ = swiped(s, screen),
    }
}

/// Hears the touch screens while the settings ask for it.
pub fn follow(c: &config::Config, hwnd: HWND) {
    thread_local! {
        static LAST: Cell<bool> = const { Cell::new(false) };
    }
    // One that is plugged in later does not matter: it is heard by the same asking.
    if LAST.replace(c.touch) != c.touch {
        crate::sys::touchscreen::listen(hwnd, c.touch);
    }
}

/// A swipe in from an edge: the bars that hide there come out, and the dock also over a full-screen app. Whether one did.
pub fn swiped(side: Side, screen: RECT) -> bool {
    let c = config::get();
    let (dock_empty, bar_empty) = config::empty();
    let main = super::taskbar::same(&screen, &gdi::screen());
    let covered = super::covered_lately().is_some_and(|m| super::taskbar::same(&m, &screen));
    let here = |e: Edge, empty: bool, all: bool| side_of(e) == side && !empty && (main || all);
    let dock = here(c.dock_edge, dock_empty, c.dock_all_monitors) && (covered || c.dock_auto_hide);
    let bar = here(c.bar_edge, bar_empty, c.bar_all_monitors) && c.bar_auto_hide && !covered;
    crate::log!("touch: a swipe from the {side:?}: {}", if dock { "the dock" } else if bar { "the top bar" } else { "nothing hides there" });
    if !dock && !bar {
        if side == Side::Bottom {
            super::start::finger_at_edge();
        }
        return false;
    }
    if side == Side::Bottom {
        super::start::not_now();
    }
    let edge = if dock { c.dock_edge } else { c.bar_edge };
    OUT.set(Some(Out { screen, edge, until: Instant::now() + STAYS }));
    if dock && covered {
        super::taskbar::pull(&screen);
    }
    super::autohide::wake();
    super::autohide::poll();
    out_timer(true);
    true
}

/// Start came for a swipe that Hull was not told of, or not yet: the dock comes all the same.
pub fn unheard() {
    let screen = super::covered_lately().unwrap_or_else(|| gdi::monitor_of(unsafe { GetForegroundWindow() }));
    swiped(Side::Bottom, screen);
}

/// A finger landed somewhere: on nothing of Hull's, what was swiped in goes.
fn landed(x: i32, y: i32) {
    let Some(o) = OUT.get() else { return };
    let ours = util::window_pid(unsafe { WindowFromPoint(POINT { x, y }) }) == std::process::id();
    // At the edge itself another swipe may begin.
    if !ours && !near_edge((x, y), &o.screen, o.edge, 40) {
        put_away();
    }
}

/// The dock or the bar was touched: it stays a while longer.
fn stay() {
    if let Some(mut o) = OUT.get() {
        o.until = Instant::now() + STAYS;
        OUT.set(Some(o));
    }
}

/// What was swiped in goes back.
pub fn put_away() {
    if OUT.take().is_some() {
        out_timer(false);
        super::taskbar::let_go();
        super::autohide::poll();
    }
}

fn out_timer(on: bool) {
    unsafe extern "system" fn look(_: HWND, _: u32, _: usize, _: u32) {
        let Some(o) = OUT.get() else { return out_timer(false) };
        // Not while something opened from it is there, or something is being moved on it.
        let busy = down() || super::itemdrag::moving().is_some() || with_app(|a| a.quick.pres.open || a.notif.pres.open || a.calendar.open || a.menu.open || a.power.open || a.launcher.open).unwrap_or(true);
        // Nor under the mouse, once that is used again.
        let under = !used() && super::taskbar::under(gdi::pointer());
        if busy || under {
            stay();
        } else if Instant::now() >= o.until {
            put_away();
        }
    }
    unsafe {
        let was = OUT_TIMER.replace(0);
        if was != 0 {
            let _ = KillTimer(None, was);
        }
        if on {
            OUT_TIMER.set(SetTimer(None, 0, 250, Some(look)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thumb_that_rolls_is_still_a_tap() {
        let list = Feel::list(40.0);
        assert_eq!(begins((8, 6), 1.5, &list), None);
        assert_eq!(begins((3, 20), 1.5, &list), Some((Does::Scroll, false)));
        assert_eq!(begins((20, 3), 1.5, &list), Some((Does::Nothing, true)), "sideways a list does nothing");
        assert_eq!(begins((20, 3), 1.0, &Feel::drags()), Some((Does::Drag, true)));
    }

    #[test]
    fn a_tap_beside_a_button_is_for_the_button() {
        let on = |x: i32, y: i32| (100..120).contains(&x) && (50..70).contains(&y);
        assert_eq!(aim((110, 60), 18.0, on), (110, 60));
        let p = aim((110, 80), 18.0, on);
        assert!(on(p.0, p.1), "just below it");
        assert_eq!(aim((110, 120), 18.0, on), (110, 120), "too far: the place itself");
    }

    #[test]
    fn a_list_goes_as_far_as_the_finger() {
        // 200 pixels in uneven steps, at 150%, where a notch is 40 DIPs.
        let (mut rest, mut sum) = (0.0, 0);
        for d in [3, 7, 11, 40, 1, 1, 1, 80, 56] {
            sum += steps(d as f32 * 120.0 / 40.0 / 1.5, &mut rest);
        }
        assert!((sum as f32 / 120.0 * 40.0 - 200.0 / 1.5).abs() < 0.5, "{sum}");
        // And back the same way.
        let mut back = 0;
        for d in [-100, -99, -1] {
            back += steps(d as f32 * 2.0, &mut rest);
        }
        assert!((sum + back).abs() <= 1);
    }

    #[test]
    fn a_list_let_go_of_slows_down_and_stands() {
        let (mut v, mut far, mut t) = (2000.0f32, 0.0, 0.0);
        while v > STANDS {
            far += coasts(&mut v, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        assert!((600.0..760.0).contains(&far) && t < 1.6, "{far} in {t}");
        // However often it is drawn, it goes as far.
        let (mut v, mut fast) = (2000.0f32, 0.0);
        while v > STANDS {
            fast += coasts(&mut v, 1.0 / 144.0);
        }
        assert!((far - fast).abs() < 15.0, "{far} {fast}");
    }

    #[test]
    fn a_finger_that_stood_throws_nothing() {
        let trail = [(1.0, (0, 0)), (1.02, (0, 40)), (1.04, (0, 80))];
        assert_eq!(speed(&trail, 1.045).1.round(), 2000.0);
        assert_eq!(speed(&trail, 1.3), (0.0, 0.0));
    }

    #[test]
    fn panels_are_larger_only_when_asked() {
        let c = |size: &str, touch| config::Config { touch_size: size.into(), touch, ..Default::default() };
        assert_eq!(larger(&c("touch", true), true), LARGER);
        assert_eq!(larger(&c("touch", true), false), 1.0, "opened with the mouse");
        assert_eq!(larger(&c("touch", false), true), 1.0);
        assert_eq!(larger(&c("always", false), false), LARGER);
        assert_eq!(larger(&c("off", true), true), 1.0);
    }
}
