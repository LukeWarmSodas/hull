//! Hull with a game controller: the dock and the bar, what opens from them, and the words of what each button does.
//!
//! Two buttons held together (`[controller] open`) bring the dock, also over a full-screen game, and take the front for it,
//! so the game hears no more of the controller as long as Hull is used; B, or the same two again, gives the front back to
//! where it was. With one of Hull's windows in front by other means (Settings, the search) the controller works there too.
//! While another program is in front it is that program's: see `sys::gamepad`.
//!
//! What the buttons do reaches Hull's own windows and no others, as messages. A panel that works with the keyboard gets the
//! keys it knows, and shows with its own mark where it is. The dock, the bar and the panels made for the pointer get a click
//! where the ring is, a small window that clicks go through. Text is typed on Hull's own keys (`keys`).

mod keys;

use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{self, Curve, Presence, Tween};
use super::draw::{self, Canvas, R, Surface, Text, round, theme};
use super::focus::{self, Go};
use super::{App, config, gdi, touch, with_app};
use crate::sys::gamepad::{self, Button, Heard};
use crate::sys::tasks;
use crate::util;

/// Something to press on a window made for the pointer.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub hwnd: HWND,
    /// On the screen, and its middle in the window (pixels).
    pub at: RECT,
    pub local: (i32, i32),
    /// The same thing has the same one, wherever it is drawn next.
    key: u64,
}

impl Spot {
    /// `corner`: where the window's picture is on the screen when it is at rest; `scale`: pixels to its DIPs.
    pub fn new(hwnd: HWND, corner: (i32, i32), scale: f32, r: R, what: &impl std::fmt::Debug) -> Spot {
        let mut h = std::hash::DefaultHasher::new();
        (hwnd.0 as isize, format!("{what:?}")).hash(&mut h);
        let px = |v: f32| (v * scale) as i32;
        let at = RECT { left: corner.0 + px(r.x), top: corner.1 + px(r.y), right: corner.0 + px(r.right()), bottom: corner.1 + px(r.bottom()) };
        Spot { hwnd, at, local: (px(r.cx()), px(r.cy())), key: h.finish() }
    }

    fn middle(&self) -> (i32, i32) {
        ((self.at.left + self.at.right) / 2, (self.at.top + self.at.bottom) / 2)
    }

    fn rect(&self) -> R {
        R::new(self.at.left as f32, self.at.top as f32, (self.at.right - self.at.left) as f32, (self.at.bottom - self.at.top) as f32)
    }
}

/// Which of Hull's windows the controller works in now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    /// The dock, the bar and the island, as one.
    Bars,
    Tray,
    Notif,
    Calendar,
    Snap,
    Shelf,
    Menu,
    Power,
    Launcher,
    Overview,
    Clip,
    Quick,
    Picker,
    Settings,
    Welcome,
    Other,
}

impl Place {
    /// Made for the pointer: Hull's ring says what a press is for.
    fn points(self) -> bool {
        matches!(self, Place::Bars | Place::Tray | Place::Notif | Place::Calendar | Place::Snap | Place::Shelf)
    }
}

/// The controller called Hull.
#[derive(Clone, Copy, Debug)]
struct Session {
    /// What was in front, to go back to.
    before: Option<HWND>,
    /// Windows did not let the dock to the front: the game still has it, and the dock lies over it.
    over: bool,
}

thread_local! {
    static SESSION: Cell<Option<Session>> = const { Cell::new(None) };
    /// The controller was used last, not the mouse: its ring and the words show.
    static LIVE: Cell<bool> = const { Cell::new(false) };
    /// It was the keyboard's arrows (`key`): no words about buttons.
    static BY_KEYS: Cell<bool> = const { Cell::new(false) };
    /// Where it is, and for how many looks.
    static PLACE: Cell<Option<(Place, u32)>> = const { Cell::new(None) };
    /// What the ring is on: on the bars, and in the panel that is open.
    static ON_BARS: Cell<Option<Spot>> = const { Cell::new(None) };
    static IN_PANEL: Cell<Option<Spot>> = const { Cell::new(None) };
    /// What the pointer is said to rest on, and the window.
    static LIT: Cell<Option<(u64, isize)>> = const { Cell::new(None) };
    static TIMER: Cell<usize> = const { Cell::new(0) };
    /// For how many looks another program has been in front.
    static LOST: Cell<u32> = const { Cell::new(0) };
    /// Something was typed into when it was looked at last.
    static TYPING: Cell<bool> = const { Cell::new(false) };
    /// When something was pressed last.
    static PRESSED: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The part of a wheel's step that is left over.
    static WHEEL: Cell<f32> = const { Cell::new(0.0) };
}

/// How often it is looked at where the ring belongs (ms), and how many looks another program has to be in front to stay there
/// (Windows passes the front around for a moment as a window closes).
const LOOK: u32 = 50;
const GONE: u32 = 4;
/// The words that have to lie over a panel go after so many looks.
const CROWDED: u32 = 80;
/// The mouse counts again this long after a press.
const JUMPS: Duration = Duration::from_millis(400);
/// Notches of a wheel a second, with the right stick all the way.
const NOTCHES: f32 = 11.0;

// -------------------------------------------------------------------------------------------------------- what others ask

/// Listens to controllers as the settings say.
pub fn follow(c: &config::Config) {
    thread_local! {
        static LAST: RefCell<Option<(bool, String)>> = const { RefCell::new(None) };
    }
    let want = (c.controller, c.controller_open.clone());
    if LAST.with(|l| l.borrow_mut().replace(want.clone())) != Some(want.clone()) {
        gamepad::follow(want.0, &want.1, |heard| super::ui_call(move || heard.into_iter().for_each(on)));
        if !want.0 {
            finish(true);
        }
    }
}

/// The dock and the bar stay out: the controller is on them, or in something opened from them.
pub fn holds() -> bool {
    SESSION.get().is_some()
}

/// The controller was used last.
pub fn live() -> bool {
    LIVE.get()
}

/// The pointer is said to rest on something of this window's.
pub fn rests_on(h: HWND) -> bool {
    LIVE.get() && LIT.get().is_some_and(|l| l.1 == h.0 as isize)
}

// ------------------------------------------------------------------------------------------------------- coming and going

/// The two buttons were held, or the command "dock" was run: the dock comes, or everything goes back to where it was.
pub fn toggle() {
    if SESSION.get().is_some() { finish(true) } else { begin() }
}

/// The command "dock": with the keyboard, as far as anybody knows.
pub fn by_command() {
    BY_KEYS.set(true);
    toggle();
}

/// Whether it is out.
pub fn is_open() -> bool {
    SESSION.get().is_some()
}

/// (dock, top bar): the main screen, which the controller begins on, has none to go to.
fn bare() -> (bool, bool) {
    let on = super::screens::layout::on(&gdi::screen());
    (!on.dock.shows(), !on.bar.shows())
}

fn begin() {
    let (dock_empty, bar_empty) = bare();
    let Some((dock, bar)) = with_app(|a| (a.taskbar.hwnd, a.topbar.hwnd)) else { return };
    if dock_empty && bar_empty {
        // Neither is there to go to.
        super::commands::run("search");
        return;
    }
    let home = if dock_empty { bar } else { dock };
    let front = tasks::front();
    super::close_popups_except(HWND::default());
    let before = Some(front).filter(|f| !f.is_invalid() && *f != dock && *f != bar);
    LIVE.set(true);
    PRESSED.set(Some(Instant::now()));
    touch::by_pad(middle_of(&gdi::screen()));
    if let Some(m) = super::covered_lately() {
        super::taskbar::pull(&m);
    }
    SESSION.set(Some(Session { before, over: false }));
    let took = tasks::come_forward(home);
    SESSION.set(Some(Session { before, over: !took }));
    crate::log!("controller: the dock is called, {}", if took { "and has the front" } else { "over what keeps the front" });
    gamepad::anyway(!took);
    gamepad::wake();
    super::fullscreen_check();
    super::autohide::wake();
    super::autohide::poll();
    ON_BARS.set(with_app(|a| super::taskbar::first_spot(a, front)).flatten());
    (PLACE.set(None), LOST.set(0));
    timer(true);
    sync(false);
}

/// Hull is done with: everything it opened closes, and what was in front before is again (`back`).
fn finish(back: bool) {
    let Some(s) = SESSION.take() else { return };
    rest();
    gamepad::anyway(false);
    super::close_popups_except(HWND::default());
    if back {
        if let Some(b) = s.before.filter(|b| unsafe { IsWindowVisible(*b).as_bool() && !IsIconic(*b).as_bool() }) {
            tasks::come_forward(b);
        }
    }
    away();
}

/// Another program came to the front, by a press on the dock or by itself: it has the controller now.
fn left() {
    if SESSION.take().is_some() {
        rest();
        gamepad::anyway(false);
        away();
    }
}

/// The bars go back to how they are without it.
fn away() {
    touch::forget();
    super::fullscreen_check();
    super::taskbar::let_go();
    super::autohide::wake();
    super::autohide::poll();
}

/// The ring, the words and the keys go. (The mouse is used, or nothing of Hull's is in front.)
fn rest() {
    LIVE.set(false);
    unlight();
    keys::close();
    PLACE.set(None);
    with_app(|a| {
        for p in [&mut a.pad.ring.pres, &mut a.pad.words.pres] {
            if p.open {
                p.hide(true);
            }
        }
        gdi::invalidate(a.pad.ring.hwnd);
        gdi::invalidate(a.pad.words.hwnd);
    });
    if SESSION.get().is_none() {
        timer(false);
    }
}

fn timer(on: bool) {
    unsafe extern "system" fn look(_: HWND, _: u32, _: usize, _: u32) {
        tick();
    }
    unsafe {
        if on && TIMER.get() == 0 {
            TIMER.set(SetTimer(None, 0, LOOK, Some(look)));
        } else if !on {
            let was = TIMER.replace(0);
            if was != 0 {
                let _ = KillTimer(None, was);
            }
        }
    }
}

fn is_ours(h: HWND) -> bool {
    !h.is_invalid() && util::window_pid(h) == std::process::id()
}

fn tick() {
    let front = tasks::front();
    match SESSION.get() {
        Some(s) if !is_ours(front) && !(s.over && Some(front) == s.before) => {
            LOST.set(LOST.get() + 1);
            if LOST.get() >= GONE {
                left();
            }
            return;
        }
        None if !is_ours(front) => return rest(),
        _ => LOST.set(0),
    }
    if !LIVE.get() {
        return;
    }
    if touch::down() {
        return rest();
    }
    if touch::mouse_went() {
        // A game that loses the front lets go of the pointer, which jumps: nobody moved it.
        if PRESSED.get().is_none_or(|t| t.elapsed() > JUMPS) {
            return rest();
        }
        touch::remember_mouse();
    }
    sync(false);
}

// --------------------------------------------------------------------------------------------------------------- the buttons

fn on(h: Heard) {
    match h {
        Heard::Called => {
            BY_KEYS.set(false);
            toggle();
        }
        Heard::Press(b, again) => {
            BY_KEYS.set(false);
            press(b, again);
        }
        Heard::Scroll(by) => scroll(by),
    }
}

/// A key the dock got because it is in front: with the controller's buttons on keys (the handhelds' back buttons), or the
/// keyboard after the command "dock". Whether it was for this.
pub fn key(vk: u32) -> bool {
    if SESSION.get().is_none() {
        return false;
    }
    let b = match vk {
        0x25 => Button::Left,
        0x26 => Button::Up,
        0x27 => Button::Right,
        0x28 => Button::Down,
        0x0D | 0x20 => Button::A,
        0x1B => Button::B,
        0x5D => Button::X,
        _ => return false,
    };
    BY_KEYS.set(true);
    press(b, false);
    true
}

fn press(b: Button, again: bool) {
    // Since it was pressed another program may have come to the front.
    if !is_ours(tasks::front()) && !SESSION.get().is_some_and(|s| s.over) {
        return;
    }
    let was_live = LIVE.replace(true);
    PRESSED.set(Some(Instant::now()));
    touch::by_pad(spot_now().map_or_else(|| middle_of(&gdi::screen()), |s| s.middle()));
    timer(true);
    if keys::is_open() {
        keys::press(b, again);
        return sync(false);
    }
    if again && !b.is_way() && !matches!(b, Button::Lt | Button::Rt) {
        return;
    }
    let Some((place, h)) = place() else { return };
    if !was_live && b.is_way() && place.points() {
        // The mouse was used since: first it shows where it is.
        return sync(false);
    }
    use Button::*;
    match b {
        Lt | Rt => super::quick::nudge("volume", b == Rt),
        View if matches!(place, Place::Bars | Place::Overview) => _ = super::commands::run("overview"),
        Menu if matches!(place, Place::Bars | Place::Quick) => _ = super::commands::run("control"),
        B if place == Place::Bars => {
            if SESSION.get().is_some() {
                return finish(true);
            }
            return rest();
        }
        B => {
            if place == Place::Settings && super::settings::records() {
                super::settings::recorded(0x1B);
            } else {
                tap(h, 0x1B);
            }
            return sync(true);
        }
        _ if b.is_way() && place.points() => step(place, h, b),
        _ if b.is_way() => tap(h, way_key(b)),
        A if place.points() => {
            if let Some(s) = spot_now() {
                click(&s, false);
            }
        }
        A => tap(h, 0x0D),
        X => match place {
            Place::Bars | Place::Tray => {
                if let Some(s) = spot_now() {
                    click(&s, true);
                }
            }
            Place::Notif => {
                if let Some(s) = spot_now() {
                    super::notif::dismiss_at(s.local);
                }
            }
            Place::Launcher | Place::Quick => tap(h, 0x5D),
            Place::Clip | Place::Overview | Place::Settings | Place::Shelf => tap(h, 0x2E),
            _ => {}
        },
        Y => match place {
            Place::Bars => _ = super::commands::run("search"),
            Place::Shelf => tap(h, 0x0D),
            Place::Settings => {
                super::settings::search();
                keys::open(h);
            }
            Place::Launcher | Place::Clip => keys::open(h),
            _ if types(place) => keys::open(h),
            _ => {}
        },
        Lb | Rb => {
            let d = if b == Lb { -1 } else { 1 };
            match place {
                Place::Settings => super::settings::turn(d),
                Place::Quick => super::quick::turn(d),
                Place::Calendar => tap(h, if d < 0 { 0x25 } else { 0x27 }),
                Place::Launcher | Place::Clip | Place::Notif => tap(h, if d < 0 { 0x21 } else { 0x22 }),
                _ => {}
            }
        }
        _ => {}
    }
    sync(false);
}

fn way_key(b: Button) -> u32 {
    match b {
        Button::Left => 0x25,
        Button::Up => 0x26,
        Button::Right => 0x27,
        _ => 0x28,
    }
}

/// A key for one of Hull's windows, with the letter Windows makes of it.
fn tap(h: HWND, vk: u32) {
    unsafe {
        SendMessageW(h, WM_KEYDOWN, Some(WPARAM(vk as usize)), Some(LPARAM(0)));
        if matches!(vk, 0x08 | 0x0D | 0x1B) {
            SendMessageW(h, WM_CHAR, Some(WPARAM(vk as usize)), Some(LPARAM(0)));
        }
    }
}

fn click(s: &Spot, right: bool) {
    let (down, up) = if right { (WM_RBUTTONDOWN, WM_RBUTTONUP) } else { (WM_LBUTTONDOWN, WM_LBUTTONUP) };
    for m in [WM_MOUSEMOVE, down, up] {
        touch::say(s.hwnd, m, s.middle(), s.local);
    }
}

fn scroll(by: f32) {
    let Some((place, h)) = place().filter(|p| LIVE.get() && matches!(p.0, Place::Launcher | Place::Notif | Place::Settings | Place::Clip | Place::Shelf)) else { return };
    let steps = WHEEL.get() + by * NOTCHES * WHEEL_DELTA as f32;
    WHEEL.set(steps.fract());
    let r = gdi::window_rect(h);
    // The clipboard's text is at the right, and what it lists goes with the other stick.
    let x = if place == Place::Clip { r.left + (r.right - r.left) * 3 / 4 } else { (r.left + r.right) / 2 };
    touch::wheel(h, false, steps as i32, (x, (r.top + r.bottom) / 2));
}

// --------------------------------------------------------------------------------------------------------- where it is

/// The window of Hull's that the controller works in: what is open on top, else the bars.
fn place() -> Option<(Place, HWND)> {
    let front = tasks::front();
    let session = SESSION.get().is_some();
    let found = with_app(|a| {
        let open = [
            (a.menu.open, Place::Menu, a.menu.hwnd),
            (a.power.open, Place::Power, a.power.hwnd),
            (a.launcher.open, Place::Launcher, a.launcher.hwnd),
            (a.overview.open, Place::Overview, a.overview.hwnd),
            (a.clip.open, Place::Clip, a.clip.hwnd),
            (a.snap.open, Place::Snap, a.snap.hwnd),
            (a.calendar.open, Place::Calendar, a.calendar.hwnd),
            (a.quick.pres.open, Place::Quick, a.quick.hwnd),
            (a.notif.pres.open, Place::Notif, a.notif.panel),
            (a.topbar.flyout_open(), Place::Tray, a.topbar.flyout.hwnd),
            (a.shelf.open, Place::Shelf, a.shelf.hwnd),
            (a.picker.open, Place::Picker, a.picker.hwnd),
            (front == a.settings.hwnd, Place::Settings, front),
            (front == a.welcome.hwnd, Place::Welcome, front),
        ];
        let bars = || a.taskbar.views.iter().map(|v| v.hwnd).chain(a.topbar.views.iter().map(|v| v.hwnd)).any(|h| h == front);
        open.into_iter().find(|o| o.0).map(|o| (o.1, o.2)).or_else(|| bars().then_some((Place::Bars, front)))
    })
    .flatten();
    found.or_else(|| {
        // Hull's own desktop (Shell mode), or the dock over a game that kept the front.
        let bars = session || is_ours(front) && util::class_name(front) == super::backdrop::CLASS;
        if bars { Some((Place::Bars, front)) } else { is_ours(front).then_some((Place::Other, front)) }
    })
}

/// What there is to press there.
fn spots(p: Place) -> Vec<Spot> {
    with_app(|a| match p {
        Place::Bars => super::taskbar::spots(a).into_iter().chain(super::topbar::spots(a)).chain(super::island::spots(a)).collect(),
        Place::Tray => super::topbar::tray_spots(a),
        Place::Notif => super::notif::spots(a),
        Place::Calendar => super::calendar::spots(a),
        Place::Snap => super::snap_picker::spots(a),
        Place::Shelf => super::shelf::spots(a),
        _ => Vec::new(),
    })
    .unwrap_or_default()
}

fn cell(p: Place) -> &'static std::thread::LocalKey<Cell<Option<Spot>>> {
    if p == Place::Bars { &ON_BARS } else { &IN_PANEL }
}

/// What the ring is on.
fn spot_now() -> Option<Spot> {
    let (p, _) = PLACE.get()?;
    p.points().then(|| cell(p).get()).flatten()
}

/// The one of `all` the ring belongs on, when it was on `was`: the same, else what is nearest to where that was, else the
/// first. Pure.
fn keep(all: &[Spot], was: Option<Spot>) -> Option<Spot> {
    let Some(w) = was else { return all.first().copied() };
    let (x, y) = w.middle();
    let far = |s: &Spot| {
        let (a, b) = s.middle();
        (a - x).abs() as i64 + (b - y).abs() as i64 * 3
    };
    all.iter().find(|s| s.key == w.key).or_else(|| all.iter().min_by_key(|s| far(s))).copied()
}

/// To the next one that way.
fn step(p: Place, h: HWND, b: Button) {
    let go = match b {
        Button::Left => Go::Left,
        Button::Right => Go::Right,
        Button::Up => Go::Up,
        _ => Go::Down,
    };
    let next = |all: &[Spot], from: Option<Spot>| {
        let hits: Vec<(R, u64)> = all.iter().map(|s| (s.rect(), s.key)).collect();
        focus::step(&hits, from.map(|s| s.key), go).and_then(|k| all.iter().find(|s| s.key == k).copied())
    };
    let was = cell(p).get();
    let all = spots(p);
    // A list goes on past what shows: it comes first, then the next in it.
    if let (Place::Notif, Go::Up | Go::Down) = (p, go) {
        let to = next(&all, was);
        if with_app(|a| super::notif::goes_on(a, was.map(|s| s.local), to.map(|s| s.local), go == Go::Down)).unwrap_or(false) {
            tap(h, way_key(b));
            unsafe {
                SendMessageW(h, super::WM_HULL_REDRAW, None, None);
            }
            let all = spots(p);
            if let Some(s) = next(&all, keep(&all, was)).or(was) {
                cell(p).set(Some(s));
            }
            return;
        }
    }
    if let Some(s) = next(&all, was) {
        cell(p).set(Some(s));
    }
}

/// Everything as it should be for where the controller is now: the ring, the words, the keys, and which window has the front.
/// `back`: B was pressed for it.
fn sync(back: bool) {
    let Some((p, h)) = place() else { return };
    let was = PLACE.get();
    let looks = was.filter(|w| w.0 == p).map_or(0, |w| w.1 + 1);
    PLACE.set(Some((p, looks)));
    if looks == 0 {
        if let Some((o, _)) = was.filter(|w| w.0.points()) {
            unlight();
            if o != Place::Bars {
                IN_PANEL.set(None);
            }
        }
        // What was opened from the bars has closed: the front is theirs again, unless what was chosen has it.
        if p == Place::Bars && was.is_some() && SESSION.get().is_some_and(|s| !s.over) && (back || is_ours(tasks::front())) {
            home();
        }
    }
    if looks == 1 {
        arrive(p, h);
    }
    let types = types(p);
    if keys::is_open() && !types {
        keys::close();
    } else if types && !TYPING.get() && !matches!(p, Place::Launcher | Place::Clip) {
        // A field that was chosen.
        keys::open(h);
    }
    TYPING.set(types);
    let spot = if p.points() {
        let all = spots(p);
        let s = keep(&all, cell(p).get());
        cell(p).set(s);
        s
    } else {
        None
    };
    light(spot);
    ring(spot);
    words(p);
}

/// The dock, or the bar where there is no dock, comes to the front.
fn home() {
    let (dock_empty, _) = bare();
    if let Some(h) = with_app(|a| if dock_empty { a.topbar.hwnd } else { a.taskbar.hwnd }) {
        tasks::come_forward(h);
        super::fullscreen_check();
    }
}

/// A panel has been drawn: on its first thing.
fn arrive(p: Place, h: HWND) {
    match p {
        Place::Menu if !super::menu::chosen() => tap(h, 0x28),
        Place::Power if !super::power_menu::chosen() => tap(h, 0x28),
        Place::Quick => tap(h, 0x24),
        // Somebody who opens the search with a controller has nothing to type on.
        Place::Launcher => keys::open(h),
        _ => {}
    }
}

/// Whether something is typed into there.
fn types(p: Place) -> bool {
    match p {
        Place::Launcher => super::launcher::is_open(),
        Place::Clip => super::clipboard::is_open(),
        Place::Quick => super::quick::typing(),
        Place::Calendar => super::calendar::typing(),
        Place::Settings => super::settings::typing(),
        _ => false,
    }
}

/// The window knows what the pointer is said to rest on, and lights it.
fn light(s: Option<Spot>) {
    let now = s.map(|s| (s.key, s.hwnd.0 as isize));
    let was = LIT.get();
    if was == now {
        return;
    }
    if was.is_some_and(|w| now.is_none_or(|n| n.1 != w.1)) {
        unlight();
    }
    LIT.set(now);
    if let Some(s) = s {
        touch::say(s.hwnd, WM_MOUSEMOVE, s.middle(), s.local);
    }
}

fn unlight() {
    if let Some((_, h)) = LIT.take() {
        touch::leave(HWND(h as *mut _));
    }
}

// ------------------------------------------------------------------------------------------------------- what it shows

pub struct Pad {
    ring: Ring,
    words: Words,
    keys: keys::Keys,
}

struct Ring {
    hwnd: HWND,
    surf: Surface,
    pres: Presence,
    /// Where it is, in the screen's pixels: x, y, w, h.
    at: [Tween; 4],
    /// The window it is on, which it lies over.
    on: HWND,
}

struct Words {
    hwnd: HWND,
    surf: Surface,
    pres: Presence,
    list: Vec<Word>,
    at: (i32, i32),
    /// The panel they are about (none: the bars).
    of: HWND,
}

/// A button, and what it does here.
type Word = (&'static str, &'static str);

/// Around the ring, for its line, and around the words, for their shadow (DIPs).
const RING_M: f32 = 6.0;
const M: f32 = 18.0;
/// The ring lies this far out from what it is on.
const OUT: f32 = 2.5;
const WORDS_H: f32 = 36.0;
const CAP: f32 = 20.0;

/// The two small buttons say what they are with a picture.
const VIEW: &str = "M5.500 5.500h8.500v8.500h-8.500z M10 14v4.500h8.500v-8.500h-4.500";
const MENU: &str = "M6 8h12M6 12h12M6 16h12";

impl Pad {
    pub fn create() -> Pad {
        let through = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let ring = draw::layered_popup(gdi::register_class("HullPadRing", Some(proc_)), through);
        let words = draw::layered_popup(gdi::register_class("HullPadWords", Some(proc_)), through);
        Pad {
            ring: Ring { hwnd: ring, surf: Surface::new(ring), pres: Presence::new(), at: [Tween::new(0.0); 4], on: HWND::default() },
            words: Words { hwnd: words, surf: Surface::new(words), pres: Presence::new(), list: Vec::new(), at: (0, 0), of: HWND::default() },
            keys: keys::Keys::create(draw::layered_popup(gdi::register_class("HullPadKeys", Some(proc_)), through)),
        }
    }
}

/// The ring goes to what a press is for.
fn ring(s: Option<Spot>) {
    let show = with_app(|a| {
        let g = &mut a.pad.ring;
        let Some(s) = s else {
            if g.pres.open {
                g.pres.hide(true);
                gdi::invalidate(g.hwnd);
            }
            return None;
        };
        let to = [s.at.left as f32, s.at.top as f32, (s.at.right - s.at.left) as f32, (s.at.bottom - s.at.top) as f32];
        let new = !g.pres.open;
        let other = std::mem::replace(&mut g.on, s.hwnd) != s.hwnd;
        if !new && !other && g.at.iter().zip(to).all(|(t, v)| t.target() == v) {
            return None;
        }
        for (t, v) in g.at.iter_mut().zip(to) {
            if new { t.set(v) } else { t.to(v, 150, Curve::Out) }
        }
        if new {
            g.pres.show(true);
        }
        gdi::invalidate(g.hwnd);
        (new || other).then_some(g.hwnd)
    })
    .flatten();
    if let Some(h) = show {
        with_app(render_ring);
        draw::show(h, true, false);
    }
}

fn render_ring(a: &mut App) {
    let g = &mut a.pad.ring;
    if g.pres.gone() {
        if g.surf.w > 0 {
            gdi::hide(g.hwnd);
            g.surf.rest();
        }
        return;
    }
    let [x, y, w, h] = std::array::from_fn(|i| g.at[i].value());
    let s = gdi::dpi(g.hwnd) as f32 / 96.0;
    let (w, h) = ((w / s).max(8.0), (h / s).max(8.0));
    g.surf.draw(w + RING_M * 2.0, h + RING_M * 2.0, |c| {
        let r = R::new(RING_M, RING_M, w, h).inset(-OUT);
        let k = (if h >= 40.0 { round::CARD } else { round::ROW } + OUT).min(r.h / 2.0);
        // Over a game anything can be behind it.
        c.rrect_line(r.x, r.y, r.w, r.h, k, theme::BLACK.alpha(0.45), 4.0);
        c.rrect_line(r.x, r.y, r.w, r.h, k, theme::text(), 2.0);
    });
    let m = (RING_M * s) as i32;
    g.surf.present(x.round() as i32 - m, y.round() as i32 - m, g.pres.t.value());
    if g.pres.moving() || g.at.iter().any(|t| !t.done()) {
        anim::frame(g.hwnd);
    }
}

/// What the buttons do there. Pure.
fn says(p: Place, session: bool, types: bool) -> Vec<Word> {
    let mut v: Vec<Word> = match p {
        Place::Bars => vec![("A", "Open"), ("X", "Menu"), ("Y", "Search"), (VIEW, "Windows"), (MENU, "Controls"), ("LT RT", "Volume")],
        Place::Tray => vec![("A", "Open"), ("X", "Menu")],
        Place::Notif => vec![("A", "Open"), ("X", "Dismiss")],
        Place::Calendar => vec![("A", "Choose"), ("LB RB", "Month")],
        Place::Snap | Place::Menu | Place::Power | Place::Picker | Place::Welcome => vec![("A", "Choose")],
        Place::Shelf => vec![("A", "Choose"), ("Y", "Open"), ("X", "Take off")],
        Place::Launcher => vec![("A", "Open"), ("X", "Menu"), ("Y", "Type")],
        Place::Overview => vec![("A", "Open"), ("X", "Close window")],
        Place::Clip => vec![("A", "Paste"), ("X", "Delete"), ("Y", "Type")],
        Place::Quick => vec![("A", "Choose"), ("X", "Menu"), ("LB RB", "Page")],
        Place::Settings => vec![("A", "Choose"), ("X", "Put back"), ("Y", "Search"), ("LB RB", "Page")],
        Place::Other => return Vec::new(),
    };
    if types && matches!(p, Place::Quick | Place::Calendar) {
        v.insert(1, ("Y", "Type"));
    }
    v.push(("B", if p == Place::Bars && !session { "Hide" } else { "Back" }));
    v
}

fn word_t() -> Text {
    Text::body()
}

fn cap_t() -> Text {
    Text::caption().selected(true).color(theme::text()).center()
}

fn cap_w(b: &str) -> f32 {
    if b.len() > 8 || b.len() == 1 { CAP } else { draw::measure(b, &cap_t()) + 12.0 }
}

/// How wide the words are, and one of them after another from `x`, around `cy`.
fn words_w(list: &[Word]) -> f32 {
    list.iter().map(|(b, w)| cap_w(b) + 6.0 + draw::measure(w, &word_t()) + 1.0).sum::<f32>() + 16.0 * list.len().saturating_sub(1) as f32
}

fn draw_words(c: &mut Canvas, list: &[Word], mut x: f32, cy: f32) {
    for (b, word) in list {
        let w = cap_w(b);
        c.rrect(x, cy - CAP / 2.0, w, CAP, CAP / 2.0, theme::fill_hover().alpha(1.5));
        // A path, or the button's own letter.
        if b.len() > 8 { c.icon(b, x + w / 2.0, cy, 13.0, theme::text(), 2.0) } else { c.text(b, x, cy - CAP / 2.0, w, CAP, &cap_t()) }
        x += w + 6.0;
        let tw = draw::measure(word, &word_t()) + 1.0;
        c.text(word, x, cy - 12.0, tw + 2.0, 24.0, &word_t());
        x += tw + 16.0;
    }
}

/// The words show below, or where they cover nothing of what is open.
fn words(p: Place) {
    let mut list = if BY_KEYS.get() || keys::is_open() { Vec::new() } else { says(p, SESSION.get().is_some(), types(p)) };
    let looks = PLACE.get().map_or(0, |p| p.1);
    // Where the bars are, which may be farther in than their own edge (over a taskbar of Windows').
    let mut ends = [0, 0];
    for (e, line, s) in [super::taskbar::line_on(&gdi::screen()), super::topbar::line_on(&gdi::screen())].into_iter().flatten() {
        // (One that is not there says nothing of use.)
        let real = |d: i32| if d > 0 && d < (s.bottom - s.top) / 4 { d } else { 0 };
        match e {
            config::Edge::Top => ends[0] = ends[0].max(real(line - s.top)),
            config::Edge::Bottom => ends[1] = ends[1].max(real(s.bottom - line)),
            _ => {}
        }
    }
    let open = place().filter(|_| p != Place::Bars).map(|(_, h)| h);
    let show = with_app(|a| {
        let w = &mut a.pad.words;
        let px = |v: f32| w.surf.px(v);
        let size = (px(words_w(&list) + 28.0), px(WORDS_H));
        let screen = gdi::monitor_of(open.unwrap_or(a.taskbar.hwnd));
        let gap = px(super::screens::GAP);
        let (at, free) = beside(screen, size, ends.map(|e| e + gap), open.map(gdi::window_rect), config::get().dock_edge != config::Edge::Top);
        // Over what somebody wants to see they do not stay.
        if !free && looks > CROWDED {
            list.clear();
        }
        if list.is_empty() {
            if w.pres.open {
                w.pres.hide(true);
                gdi::invalidate(w.hwnd);
            }
            return None;
        }
        let new = !w.pres.open;
        let other = std::mem::replace(&mut w.of, open.unwrap_or_default()) != open.unwrap_or_default();
        if !new && !other && w.at == at && w.list == list {
            return None;
        }
        (w.at, w.list) = (at, list);
        if new {
            w.pres.show(true);
        }
        gdi::invalidate(w.hwnd);
        (new || other).then_some(w.hwnd)
    })
    .flatten();
    if let Some(h) = show {
        with_app(render_words);
        draw::show(h, true, false);
    }
}

/// Where something `size` goes on `screen`: in the middle of its lower end, else in a corner there, else at the upper end;
/// the first of them that keeps clear of `not`. `ends`: how far in the bars reach at the top and the bottom. And whether it does keep clear. Pure.
fn beside(screen: RECT, size: (i32, i32), ends: [i32; 2], not: Option<RECT>, low_first: bool) -> ((i32, i32), bool) {
    let xs = [(screen.left + screen.right - size.0) / 2, screen.left + ends[1].min(24), screen.right - ends[1].min(24) - size.0];
    let (low, high) = (screen.bottom - ends[1] - size.1, screen.top + ends[0]);
    let ys = if low_first { [low, high] } else { [high, low] };
    let free = |(x, y): (i32, i32)| not.is_none_or(|n| x + size.0 <= n.left || x >= n.right || y + size.1 <= n.top || y >= n.bottom);
    ys.iter().flat_map(|y| xs.iter().map(|x| (*x, *y))).find(|p| free(*p)).map_or(((xs[0], ys[0]), false), |p| (p, true))
}

fn render_words(a: &mut App) {
    let w = &mut a.pad.words;
    if w.pres.gone() {
        if w.surf.w > 0 {
            gdi::hide(w.hwnd);
            w.surf.rest();
        }
        return;
    }
    let list = w.list.clone();
    let wide = words_w(&list) + 28.0;
    let k = w.pres.t.value();
    w.surf.draw(wide + M * 2.0, WORDS_H + M * 2.0, |c| {
        c.panel(M, M, wide, WORDS_H, WORDS_H / 2.0);
        draw_words(c, &list, M + 14.0, M + WORDS_H / 2.0);
    });
    w.surf.present(w.at.0 - w.surf.px(M), w.at.1 - w.surf.px(M), k);
    if w.pres.moving() {
        anim::frame(w.hwnd);
    }
}

fn middle_of(r: &RECT) -> (i32, i32) {
    ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(|a| {
                if hwnd == a.pad.ring.hwnd {
                    render_ring(a);
                } else if hwnd == a.pad.words.hwnd {
                    render_words(a);
                } else {
                    keys::render(a);
                }
            });
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(-1), // HTTRANSPARENT
        WM_MOUSEACTIVATE | WM_POINTERACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// ----------------------------------------------------------------------------------------------------------- the self-test

/// Where the ring is (`None`: nowhere), whether the words show, and whether the keys do.
pub fn state() -> (Option<RECT>, bool, bool) {
    let (ring, words) = with_app(|a| (a.pad.ring.pres.open, a.pad.words.pres.open)).unwrap_or_default();
    (spot_now().filter(|_| ring).map(|s| s.at), words, keys::is_open())
}

/// Where it works now.
pub fn at() -> Option<Place> {
    PLACE.get().map(|p| p.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(key: u64, x: i32, y: i32) -> Spot {
        Spot { hwnd: HWND::default(), at: RECT { left: x, top: y, right: x + 40, bottom: y + 40 }, local: (0, 0), key }
    }

    #[test]
    fn the_ring_stays_on_what_it_was_on() {
        let all = [spot(1, 0, 0), spot(2, 50, 0), spot(3, 100, 0)];
        let on = |was: Option<Spot>| keep(&all, was).map(|s| s.key);
        assert_eq!(on(None), Some(1));
        assert_eq!(on(Some(spot(3, 0, 0))), Some(3), "it moved");
        assert_eq!(on(Some(spot(9, 48, 0))), Some(2), "it went: what is there now");
        assert_eq!(keep(&[], Some(spot(1, 0, 0))).map(|s| s.key), None);
    }

    #[test]
    fn the_same_thing_is_the_same_where_it_is_drawn_next() {
        let of = |x: f32, what: &str| Spot::new(HWND::default(), (100, 200), 1.5, R::new(x, 10.0, 20.0, 20.0), &what);
        assert_eq!(of(0.0, "a").key, of(40.0, "a").key);
        assert_ne!(of(0.0, "a").key, of(0.0, "b").key);
        let s = of(40.0, "a");
        assert_eq!((s.at.left, s.at.top, s.at.right, s.at.bottom, s.local), (160, 215, 190, 245, (75, 30)));
    }

    #[test]
    fn the_words_cover_nothing() {
        let s = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let at = |not| beside(s, (600, 54), [60, 100], not, true).0;
        assert_eq!(at(None), (660, 926));
        let r = |left, top, right, bottom| Some(RECT { left, top, right, bottom });
        assert_eq!(at(r(1300, 60, 1900, 980)), (660, 926), "the control centre is at the side");
        assert_eq!(at(r(640, 500, 1300, 980)), (24, 926), "a menu over the dock");
        assert_eq!(at(r(0, 200, 1920, 1080)), (660, 60), "at the other end");
        assert_eq!(at(r(0, 0, 1920, 1080)), (660, 926), "all of it");
        assert_eq!(beside(s, (600, 54), [60, 100], None, false), ((660, 60), true));
        assert!(!beside(s, (600, 54), [60, 100], Some(s), true).1);
    }

    #[test]
    fn every_place_says_how_to_go_back() {
        for p in [Place::Bars, Place::Tray, Place::Notif, Place::Calendar, Place::Snap, Place::Shelf, Place::Menu, Place::Power, Place::Launcher, Place::Overview, Place::Clip, Place::Quick, Place::Picker, Place::Settings, Place::Welcome] {
            let v = says(p, true, true);
            assert_eq!(v.last(), Some(&("B", "Back")), "{p:?}");
            assert!(v.iter().all(|w| v.iter().filter(|o| o.0 == w.0).count() == 1), "{p:?}: one thing a button");
        }
    }
}
