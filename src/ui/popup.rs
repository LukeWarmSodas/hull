//! Pop-ups apart from the bar: volume and brightness levels and short confirmations (the OSD), and notifications. Two
//! windows, so a level never waits behind a notification: it shows below it.
//!
//! They keep clear of the bar, the island and the dock, also of where these come out while they are hidden. Each floats a little away from what it is anchored to (below the bar, above the dock, in a corner), in the island's
//! colour, and comes from that side: a level or a confirmation as a drop that opens to its whole width, a notification growing
//! into its place. They leave faster, the way they came.
//!
//! A level stays while the pointer is on it, and has a knob then: the wheel turns it, and it can be dragged.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{self, Curve, Tween};
use super::draw::{self, R, Surface, Text, theme};
use super::island::{self, Level, Show};
use super::notif::Item;
use super::quick::{self, Act};
use super::{App, gdi, with_app};
use crate::util;

/// Room around the pill for its shadow and the slide.
const M: f32 = 28.0;
/// The gap to what the pop-up is anchored to.
const GAP: f32 = super::screens::GAP;
const TIMER_HIDE: usize = 1;
/// How long a level stays, in ms: after it changed, and after the pointer left it.
const LEVEL_MS: u32 = 1500;
/// How long a notification stays after its menu closed.
const LEFT_MS: u32 = 2000;
/// How much bigger the knob is while it is held.
const HELD: f32 = 1.16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Osd,
    Toast,
}

pub struct Popup {
    pub hwnd: HWND,
    surf: Surface,
    show: Option<Show>,
    t: Tween,
    level: Tween,
    queue: Vec<Item>,
    /// A notification's menu is open: it waits for that.
    menu: bool,
    pill: R,
    /// The pointer is on a level.
    over: bool,
    /// The knob is held: how far its middle is from the pointer, in DIPs.
    held: Option<f32>,
    /// How far the knob is out (see `island::draw_content`).
    knob: Tween,
    /// Where the pointer was when the pop-up came. One that comes under a pointer at rest leaves by itself.
    rest: (i32, i32),
}

impl Popup {
    pub fn create(kind: Kind) -> Popup {
        let class = gdi::register_class(if kind == Kind::Osd { "HullOsd" } else { "HullToast" }, Some(proc_));
        let hwnd = draw::layered_popup(class, WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW);
        Popup { hwnd, surf: Surface::new(hwnd), show: None, t: Tween::new(0.0), level: Tween::new(0.0), queue: Vec::new(), menu: false, pill: R::default(), over: false, held: None, knob: Tween::new(0.0), rest: (0, 0) }
    }

    /// Whether its level is being dragged.
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// The level it shows and is not taking away.
    fn level(&self) -> Option<(Level, Option<f32>)> {
        match self.show {
            Some(Show::Level(k, v)) if self.t.target() > 0.5 => Some((k, v)),
            _ => None,
        }
    }

    /// The knob comes out, goes, or is a little bigger in the hand.
    fn turn_knob(&mut self) {
        self.knob.to(if self.held() { HELD } else if self.over { 1.0 } else { 0.0 }, 140, Curve::Out);
        gdi::invalidate(self.hwnd);
    }

    /// It goes away: nothing is on it any more.
    fn let_go(&mut self) {
        (self.over, self.held, self.menu) = (false, None, false);
        self.knob.set(0.0);
    }
}

fn of(a: &mut App, kind: Kind) -> &mut Popup {
    if kind == Kind::Osd { &mut a.osd } else { &mut a.toast }
}

fn kind_of(a: &App, hwnd: HWND) -> Kind {
    if hwnd == a.toast.hwnd { Kind::Toast } else { Kind::Osd }
}

/// The pill's size for what it shows. Pure.
fn size_of(s: &Show) -> (f32, f32) {
    match s {
        Show::Level(..) => (300.0, 36.0),
        Show::Note(_) => (380.0, 64.0),
        Show::Hint(_, text) => (draw::measure(text, &Text::new(12.5, theme::text()).w(500)) + 16.0 + 10.0 + 36.0, 34.0),
    }
}

/// Where it is anchored: (top: below the bar / false: above the dock, horizontal: -1 left... 0 centre, 1 right).
fn anchor(kind: Kind) -> (bool, i32) {
    let c = super::config::get();
    match kind {
        Kind::Osd => (c.osd_pos != "bottom", 0),
        Kind::Toast => match c.note_pos.as_str() {
            "bottom-right" => (false, 1),
            "top-right" => (true, 1),
            _ => (true, 0),
        },
    }
}

/// Volume, brightness or a confirmation, in the OSD pop-up.
pub fn show(s: Show) {
    with_app(|a| {
        let p = &mut a.osd;
        // What is in the hand stays there. This may be Windows telling of where it just was.
        if p.held() {
            return;
        }
        match (&p.show, &s) {
            (Some(Show::Level(k0, _)), Show::Level(k, v)) if k0 == k && p.t.target() > 0.5 => p.level.to(v.unwrap_or(0.0), 120, Curve::Out),
            (_, Show::Level(_, v)) => p.level.set(v.unwrap_or(0.0)),
            _ => {}
        }
        let ms = match s {
            Show::Level(..) => LEVEL_MS,
            // What went wrong takes longer to read than what was done.
            Show::Hint(super::draw::icon::WARN, _) => 2800,
            _ => 1400,
        };
        island::MODE.store(if matches!(s, Show::Level(..)) { 1 } else { 3 }, std::sync::atomic::Ordering::SeqCst);
        p.show = Some(s);
        present_in(a, Kind::Osd, ms);
    });
}

/// A notification: queued, shown one at a time for 5 s each, where the settings say.
pub fn note(item: Item) {
    let first = with_app(|a| {
        a.toast.queue.push(item);
        a.toast.queue.len() == 1
    })
    .unwrap_or(false);
    if first {
        next_note();
    }
}

/// Takes away the notifications `gone` says so of: those waiting, and the one that shows.
pub fn drop_those(gone: fn(&Item) -> bool) {
    let first = with_app(|a| {
        let q = &mut a.toast.queue;
        let first = q.first().is_some_and(gone);
        let mut i = 0;
        q.retain(|n| {
            i += 1;
            i == 1 || !gone(n)
        });
        first
    });
    if first == Some(true) {
        go_on(Kind::Toast);
    }
}

fn next_note() {
    with_app(|a| {
        let Some(item) = a.toast.queue.first().cloned() else {
            hide(a, Kind::Toast);
            return;
        };
        if let Ok(mut t) = super::notif::LAST_BANNER.lock() {
            *t = item.title.clone();
        }
        super::notif::BANNERS_SHOWN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        island::MODE.store(2, std::sync::atomic::Ordering::SeqCst);
        a.toast.show = Some(Show::Note(item));
        present_in(a, Kind::Toast, 5000);
    });
}

/// Whether the pop-up is on screen (or on its way).
pub fn visible(p: &Popup) -> bool {
    p.t.target() > 0.0 || !p.t.done()
}

/// The short message that shows now.
pub fn said() -> Option<String> {
    with_app(|a| match &a.osd.show {
        Some(Show::Hint(_, t)) if a.osd.t.target() > 0.0 => Some(t.clone()),
        _ => None,
    })
    .flatten()
}

/// Puts the short message away at once.
pub fn hush() {
    with_app(|a| {
        a.osd.t.set(0.0);
        a.osd.show = None;
        a.osd.let_go();
        gdi::hide(a.osd.hwnd);
        a.osd.surf.rest();
    });
}

/// Puts both away at once (screenshot mode, a change of where they go).
pub fn clear() {
    with_app(|a| {
        for k in [Kind::Osd, Kind::Toast] {
            let p = of(a, k);
            p.queue.clear();
            p.t.set(0.0);
            p.show = None;
            p.let_go();
            gdi::hide(p.hwnd);
            p.surf.rest();
        }
    });
}

/// Keeps what is showing (screenshot mode).
pub fn hold() {
    with_app(|a| unsafe {
        let _ = KillTimer(Some(a.osd.hwnd), TIMER_HIDE);
        let _ = KillTimer(Some(a.toast.hwnd), TIMER_HIDE);
    });
}

/// Filming: the volume pop-up leaves.
pub fn film_fade() {
    on_timer(Kind::Osd);
}

/// Filming: the notification leaves.
pub fn film_unnote() {
    on_timer(Kind::Toast);
}

/// Screenshot mode: the level as under the pointer, or held.
pub fn shot_knob(held: bool) {
    with_app(|a| {
        a.osd.knob.set(if held { HELD } else { 1.0 });
        gdi::invalidate(a.osd.hwnd);
    });
}

fn present_in(a: &mut App, kind: Kind, ms: u32) {
    let p = of(a, kind);
    if p.t.target() < 1.0 {
        p.rest = pointer();
        // Back before it was quite gone.
        p.turn_knob();
    }
    if anim::reduced() {
        p.t.set(1.0);
    } else if p.t.target() < 1.0 {
        p.t.to(1.0, 380, Curve::Settle);
    }
    unsafe {
        let _ = SetTimer(Some(p.hwnd), TIMER_HIDE, ms, None);
    }
    let h = p.hwnd;
    render(a, kind);
    draw::show(h, true, false);
}

fn hide(a: &mut App, kind: Kind) {
    let p = of(a, kind);
    (p.over, p.held) = (false, None);
    if anim::reduced() {
        p.t.set(0.0);
    } else {
        p.t.to(0.0, 160, Curve::Out);
    }
    render(a, kind);
}

/// Its time is over.
fn on_timer(kind: Kind) {
    let stays = with_app(|a| {
        let p = of(a, kind);
        unsafe {
            let _ = KillTimer(Some(p.hwnd), TIMER_HIDE);
        }
        // Not under the pointer, nor under its menu: its time begins again when that is gone.
        p.level().is_some() && (p.over || p.held()) || p.menu
    });
    if stays == Some(false) {
        go_on(kind);
    }
}

/// What shows leaves, and the next one waiting comes.
fn go_on(kind: Kind) {
    let more = with_app(|a| {
        let p = of(a, kind);
        unsafe {
            let _ = KillTimer(Some(p.hwnd), TIMER_HIDE);
        }
        if kind == Kind::Toast && !p.queue.is_empty() {
            p.queue.remove(0);
        }
        kind == Kind::Toast && !p.queue.is_empty()
    })
    .unwrap_or(false);
    if more {
        next_note();
    } else {
        with_app(|a| hide(a, kind));
        if kind == Kind::Osd || with_app(|a| a.toast.queue.is_empty()).unwrap_or(true) {
            island::MODE.store(0, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

fn render(a: &mut App, kind: Kind) {
    let (top, side) = anchor(kind);
    // A level or a confirmation goes below a notification in the same place, and follows it as it comes and goes.
    let under = if kind == Kind::Osd && (top, side) == anchor(Kind::Toast) && a.toast.show.is_some() { (a.toast.pill.h + GAP) * a.toast.t.value() } else { 0.0 };
    // Past the bar or the dock on that side, whether it is out now or not: nothing covers them, the island included.
    use super::config::Edge;
    let [in_top, in_bottom, in_right] = [Edge::Top, Edge::Bottom, Edge::Right].map(super::screens::inset_at_rest);
    let p = of(a, kind);
    let Some(show) = p.show.clone() else { return };
    let (t, lv, knob) = (p.t.value(), p.level.value(), p.knob.value());
    let moving = !p.t.done() || !p.level.done() || !p.knob.done();
    let (w, h) = size_of(&show);
    let (cw, ch) = (w + M * 2.0, h + M * 2.0);
    let pill = R::new(M, M, w, h);
    p.pill = pill;
    // Slides in from the side it is anchored to.
    let slide = (1.0 - t) * GAP * if top { -1.0 } else { 1.0 };
    p.surf.draw(cw, ch, |c| {
        if t <= 0.001 {
            return;
        }
        let note = matches!(show, Show::Note(_));
        let edge = if top { M } else { M + h };
        c.with_transform(if note { anim::grow(t) } else { 1.0 }, M + w / 2.0, edge, 0.0, slide, |c| {
            // As round as it is high at first, and out to both sides from there. What it says stands still and is uncovered.
            let wide = if note { w } else { (h + (w - h) * t).max(h) };
            let now = R::new(M + (w - wide) / 2.0, M, wide, h);
            let r = if matches!(show, Show::Note(_)) { draw::round::SMALL } else { h / 2.0 };
            c.shadow(now.x, now.y, now.w, now.h, r, 0.8);
            c.ground(now.x, now.y, now.w, now.h, r);
            c.rim(now.x, now.y, now.w, now.h, r);
            c.with_clip(now.x, now.y, now.w, now.h, r, 1.0, |c| island::draw_content(c, pill, &show, lv, knob));
        });
    });
    // Its place on the screen, in pixels.
    let s = gdi::screen();
    let k = p.surf.scale;
    let px = |v: f32| (v * k).round() as i32;
    let x = match side {
        0 => (s.left + s.right) / 2 - px(cw) / 2,
        _ => s.right - px(in_right + GAP + w) - px(M),
    };
    let y = if top {
        s.top + px(in_top + GAP + under) - px(M)
    } else {
        s.bottom - px(in_bottom + GAP) - px(h) - px(M)
    };
    p.surf.present(x, y, if anim::reduced() { t } else { (t * 1.6).clamp(0.0, 1.0) });
    let hwnd = p.hwnd;
    if moving {
        anim::frame(hwnd);
    } else if t <= 0.001 {
        p.let_go();
        gdi::hide(hwnd);
        p.surf.rest();
    }
    // Also after its last frame: that one is where it stays.
    if kind == Kind::Toast && visible(&a.osd) {
        gdi::invalidate(a.osd.hwnd);
    }
}

fn pointer() -> (i32, i32) {
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// Whose slider a level is.
fn act_of(k: Level) -> Act {
    match k {
        Level::Volume => Act::Volume,
        Level::Brightness => Act::Bright,
    }
}

/// The pointer moves on a level: it stays, and its knob comes out.
fn on_move() {
    let on = with_app(|a| {
        let p = &mut a.osd;
        if p.over || p.level().is_none() || pointer() == p.rest {
            return None;
        }
        p.over = true;
        p.turn_knob();
        Some(p.hwnd)
    })
    .flatten();
    if let Some(h) = on {
        super::tips::track_leave(h);
    }
}

/// The pointer left.
fn on_leave() {
    with_app(|a| {
        let p = &mut a.osd;
        if std::mem::take(&mut p.over) && !p.held() {
            p.turn_knob();
            // A short message in its place has a time of its own.
            if p.level().is_some() {
                unsafe {
                    let _ = SetTimer(Some(p.hwnd), TIMER_HIDE, LEVEL_MS, None);
                }
            }
        }
    });
}

/// A press on a level takes its knob. Beside the knob, that comes to the pointer.
fn on_press(hwnd: HWND, x: i32, y: i32) {
    let beside = with_app(|a| {
        let p = &mut a.osd;
        let (_, v) = p.level().filter(|_| p.hwnd == hwnd)?;
        let (dx, dy) = p.surf.dip(x, y);
        let line = island::level_line(p.pill, v.is_none());
        if !p.pill.contains(dx, dy) || dx < line.x - 6.0 || dx > line.right() + 6.0 {
            return None;
        }
        let off = island::knob_at(line, p.level.target()) - dx;
        let on = off.abs() <= island::KNOB + 1.0;
        p.held = Some(if on { off } else { 0.0 });
        p.turn_knob();
        Some(!on)
    })
    .flatten();
    if let Some(beside) = beside {
        unsafe {
            SetCapture(hwnd);
        }
        if beside {
            on_drag(x, y);
        }
    }
}

/// The pointer moved: the knob follows if it is held. Returns whether it is.
fn on_drag(x: i32, y: i32) -> bool {
    let to = with_app(|a| {
        let p = &mut a.osd;
        let off = p.held?;
        let (k, was) = p.level()?;
        let v = island::level_at(island::level_line(p.pill, was.is_none()), p.surf.dip(x, y).0 + off);
        if (v - p.level.target()).abs() < 0.001 {
            return Some(None);
        }
        p.level.set(v);
        p.show = Some(Show::Level(k, Some(v)));
        gdi::invalidate(p.hwnd);
        Some(Some((act_of(k), v)))
    })
    .flatten();
    if let Some(Some((act, v))) = to {
        quick::set_level(act, v);
    }
    to.is_some()
}

/// The knob was let go, or another window took the pointer.
fn on_release(hwnd: HWND) {
    let mut at = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut at);
        let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut at);
    }
    let over = with_app(|a| {
        let p = &mut a.osd;
        p.held.take()?;
        let (dx, dy) = p.surf.dip(at.x, at.y);
        p.over = p.pill.contains(dx, dy);
        p.turn_knob();
        if !p.over {
            unsafe {
                let _ = SetTimer(Some(p.hwnd), TIMER_HIDE, LEVEL_MS, None);
            }
        }
        Some(p.over)
    })
    .flatten();
    if over == Some(true) {
        super::tips::track_leave(hwnd);
    }
}

/// The wheel, or two fingers, over a level.
fn on_wheel(hwnd: HWND, delta: i32) {
    let Some((k, _)) = with_app(|a| a.osd.level().filter(|_| a.osd.hwnd == hwnd && !a.osd.held())).flatten() else { return };
    if let Some(v) = quick::scrolled(act_of(k), delta) {
        quick::set_level(act_of(k), v);
        show(Show::Level(k, Some(v)));
    }
}

/// A level's window, and the pixel in it where its knob is at `v` (`selftest items`).
pub fn level_place(v: f32) -> Option<(HWND, (i32, i32))> {
    with_app(|a| {
        let p = &a.osd;
        let (_, was) = p.level()?;
        let s = p.surf.scale;
        Some((p.hwnd, ((island::knob_at(island::level_line(p.pill, was.is_none()), v) * s).round() as i32, (p.pill.cy() * s).round() as i32)))
    })
    .flatten()
}

fn on_click(kind: Kind, x: i32, y: i32, right: bool) {
    let note = with_app(|a| {
        let p = of(a, kind);
        let (dx, dy) = p.surf.dip(x, y);
        match &p.show {
            Some(Show::Note(it)) if p.pill.contains(dx, dy) => Some(it.clone()),
            _ => None,
        }
    })
    .flatten();
    let Some(it) = note else { return };
    if right {
        with_app(|a| a.toast.menu = true);
        // Its menu is not in the way of what shows, and it is not taken away under it.
        if !super::notif::menu(it, || go_on(Kind::Toast), menu_closed) {
            with_app(|a| a.toast.menu = false);
        }
    } else if super::notif::open(&it) {
        // Its app comes forward and the card goes (the next one waiting shows); one with no app to open stays as it is.
        go_on(kind);
    }
}

/// A notification's menu closed: the notification has a little time of its own again.
fn menu_closed() {
    with_app(|a| {
        let p = &mut a.toast;
        if std::mem::take(&mut p.menu) {
            unsafe {
                let _ = SetTimer(Some(p.hwnd), TIMER_HIDE, LEFT_MS, None);
            }
        }
    });
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let kind = with_app(|a| kind_of(a, hwnd)).unwrap_or(Kind::Osd);
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(|a| render(a, kind));
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_HIDE => {
            on_timer(kind);
            LRESULT(0)
        }
        WM_NCHITTEST => draw::panel_hit(hwnd, lparam, M),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = util::lparam_point(lparam);
            on_press(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE if kind == Kind::Osd => {
            let (x, y) = util::lparam_point(lparam);
            if !on_drag(x, y) {
                on_move();
            }
            LRESULT(0)
        }
        // WM_MOUSELEAVE
        0x02A3 if kind == Kind::Osd => {
            on_leave();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            on_wheel(hwnd, util::hiword(wparam.0) as i16 as i32);
            LRESULT(0)
        }
        // Letting go of the pointer ends up here as well.
        WM_CAPTURECHANGED if kind == Kind::Osd => {
            on_release(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP if kind == Kind::Osd && with_app(|a| a.osd.held()).unwrap_or(false) => {
            unsafe {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = util::lparam_point(lparam);
            on_click(kind, x, y, msg == WM_RBUTTONUP);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => {
            super::request_quit();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
