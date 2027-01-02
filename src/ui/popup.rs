//! Pop-ups apart from the bar: volume and brightness levels and short confirmations (the OSD), and notifications. Two
//! windows, so a level never waits behind a notification: it shows below it.
//!
//! They keep clear of the bar, the island and the dock, also of where these come out while they are hidden. Each floats a little away from what it is anchored to (below the bar, above the dock, in a corner), in the island's
//! colour, and comes from that side: a level or a confirmation as a drop that opens to its whole width, a notification growing
//! into its place. They leave faster, the way they came.
//!
//! All of them stay while the pointer is on them. A level has a knob then: the wheel turns it, and it can be dragged.
//!
//! They come on the main screen or on the one the pointer is on, as the settings say, in the scaling of that one.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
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
/// How long a notification stays at least after the pointer or its menu left it.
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
    /// When its time is over, or how much of it (ms) is left while it stands still: the pointer is on it, or its menu is open.
    due: Instant,
    left: u32,
    /// The screen it is on.
    screen: RECT,
    /// A notification's menu is open: it waits for that.
    menu: bool,
    pill: R,
    /// The pointer is on a level or a notification, and on the button of that.
    over: bool,
    hot: bool,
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
        Popup { hwnd, surf: Surface::new(hwnd), show: None, t: Tween::new(0.0), level: Tween::new(0.0), queue: Vec::new(), due: Instant::now(), left: 0, screen: RECT::default(), menu: false, pill: R::default(), over: false, hot: false, held: None, knob: Tween::new(0.0), rest: (0, 0) }
    }

    /// Whether its level is being dragged.
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// It leaves this long from now.
    fn leave_in(&mut self, ms: u32) {
        self.due = Instant::now() + Duration::from_millis(ms as u64);
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_HIDE, ms, None);
        }
    }

    /// Its time stands still.
    fn stop_time(&mut self) {
        self.left = self.due.saturating_duration_since(Instant::now()).as_millis() as u32;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HIDE);
        }
    }

    /// Its time goes on, unless something still holds it.
    fn resume_time(&mut self) {
        if !self.over && !self.menu {
            self.leave_in(stays(self.left, self.queue.len()).max(LEFT_MS));
        }
    }

    /// A notification shows and is not on its way out.
    fn notes(&self) -> bool {
        matches!(self.show, Some(Show::Note(_))) && self.t.target() > 0.5
    }

    /// Whether this pixel is on the button of the notification that shows.
    fn on_step(&self, x: i32, y: i32) -> bool {
        let (dx, dy) = self.surf.dip(x, y);
        matches!(&self.show, Some(Show::Note(it)) if it.step.as_ref().is_some_and(|s| island::note_step(s, self.pill).contains(dx, dy)))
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
        (self.over, self.hot, self.held, self.menu) = (false, false, None, false);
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
        Show::Note(it) => (if it.step.is_some() { 420.0 } else { 380.0 }, 64.0),
        Show::Hint(_, text) => (draw::measure(text, &Text::new(12.5, theme::text()).w(500)) + 16.0 + 10.0 + 36.0, 34.0),
    }
}

/// Where it is anchored: (top: below the bar / false: above the dock, horizontal: -1 left... 0 centre, 1 right).
fn anchor(kind: Kind) -> (bool, i32) {
    let c = super::config::get();
    match kind {
        Kind::Osd => (c.osd_pos != "bottom", 0),
        Kind::Toast => match c.note_pos.as_str() {
            "bottom-left" => (false, -1),
            "bottom-right" => (false, 1),
            "top-left" => (true, -1),
            "top-right" => (true, 1),
            _ => (true, 0),
        },
    }
}

/// The screen a pop-up that comes now is for.
fn screen_now() -> RECT {
    if super::config::get().popup_screen == "pointer" { gdi::pointer_monitor() } else { gdi::screen() }
}

/// How long (ms) a notification stays that has `ms` to itself, with `all` of them there: the others are not kept waiting for
/// minutes, and every one is in the panel. Pure.
fn stays(ms: u32, all: usize) -> u32 {
    match all {
        0 | 1 => ms,
        2..=6 => ms.min(4000),
        _ => ms.min(1500),
    }
}

/// Where the corner of a pop-up `w` by `h` goes on screen `s`, `gap` away from the bar or dock at its sides, which reach in
/// by `inset` (left, top, right, bottom), and `under` further in. All in pixels. Pure.
fn spot(s: RECT, inset: [i32; 4], (top, side): (bool, i32), (w, h): (i32, i32), gap: i32, under: i32) -> (i32, i32) {
    let x = match side {
        0 => (s.left + s.right - w) / 2,
        1 => s.right - inset[2] - gap - w,
        _ => s.left + inset[0] + gap,
    };
    (x, if top { s.top + inset[1] + gap + under } else { s.bottom - inset[3] - gap - h - under })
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

/// A notification: queued, shown one at a time, where and for as long as the settings say.
pub fn note(item: Item) {
    let first = with_app(|a| {
        let p = &mut a.toast;
        p.queue.push(item);
        // The one that shows makes room a little sooner.
        let most = stays(u32::MAX, p.queue.len());
        if p.notes() && !p.over && !p.menu && p.due > Instant::now() + Duration::from_millis(most as u64) {
            p.leave_in(most);
        }
        p.queue.len() == 1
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
        // Under a pointer that rests where the last one was, it leaves by itself.
        (a.toast.over, a.toast.hot, a.toast.rest) = (false, false, pointer());
        let ms = stays(super::config::get().note_seconds * 1000, a.toast.queue.len());
        present_in(a, Kind::Toast, ms);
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
    // Each comes where it is looked for now; what only changes stays where it is.
    let s = screen_now();
    if s != p.screen && (kind == Kind::Toast || p.t.target() < 1.0) {
        p.screen = s;
        p.t.set(0.0);
    }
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
    p.leave_in(ms);
    let h = p.hwnd;
    render(a, kind);
    draw::show(h, true, false);
}

fn hide(a: &mut App, kind: Kind) {
    let p = of(a, kind);
    (p.over, p.hot, p.held) = (false, false, None);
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
        (p.level().is_some() || p.notes()) && (p.over || p.held() || p.menu)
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
    let under = if kind == Kind::Osd && (top, side) == anchor(Kind::Toast) && a.toast.show.is_some() && a.toast.screen == a.osd.screen { (a.toast.pill.h + GAP) * a.toast.t.value() } else { 0.0 };
    // Past the bar or the dock on that side, whether it is out now or not: nothing covers them, the island included.
    use super::config::Edge;
    let p = of(a, kind);
    let Some(show) = p.show.clone() else { return };
    // Its screen may have been unplugged, or have another resolution now.
    p.screen = super::screens::still_there(p.screen, &gdi::monitors());
    let s = p.screen;
    let inset = [Edge::Left, Edge::Top, Edge::Right, Edge::Bottom].map(|e| super::screens::inset_at_rest(e, &s));
    p.surf.go_to(&s);
    let (t, lv, knob) = (p.t.value(), p.level.value(), p.knob.value());
    let hot = p.hot;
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
            c.with_clip(now.x, now.y, now.w, now.h, r, 1.0, |c| island::draw_content(c, pill, &show, lv, knob, hot));
        });
    });
    // Its place on the screen, in pixels.
    let k = p.surf.scale;
    let px = |v: f32| (v * k).round() as i32;
    let (x, y) = spot(s, inset.map(px), (top, side), (px(w), px(h)), px(GAP), px(under));
    let (x, y) = (x - px(M), y - px(M));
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

/// The pointer moves on a level or a notification: it stays, and a level's knob comes out.
fn on_move(kind: Kind) {
    let on = with_app(|a| {
        let p = of(a, kind);
        if p.over || p.level().is_none() && !p.notes() || pointer() == p.rest {
            return None;
        }
        p.over = true;
        if p.notes() {
            // Its menu stopped it before.
            if !p.menu {
                p.stop_time();
            }
        } else {
            p.turn_knob();
        }
        Some(p.hwnd)
    })
    .flatten();
    if let Some(h) = on {
        super::tips::track_leave(h);
    }
}

/// The pointer is on a notification's button, or not.
fn on_button(x: i32, y: i32) {
    with_app(|a| {
        let p = &mut a.toast;
        let hot = p.over && p.on_step(x, y);
        if hot != p.hot {
            p.hot = hot;
            gdi::invalidate(p.hwnd);
        }
    });
}

/// The pointer left.
fn on_leave(kind: Kind) {
    with_app(|a| {
        let p = of(a, kind);
        if std::mem::take(&mut p.hot) {
            gdi::invalidate(p.hwnd);
        }
        if p.notes() {
            if std::mem::take(&mut p.over) {
                p.resume_time();
            }
            return;
        }
        if std::mem::take(&mut p.over) && !p.held() {
            p.turn_knob();
            // A short message in its place has a time of its own.
            if p.level().is_some() {
                p.leave_in(LEVEL_MS);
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
            p.leave_in(LEVEL_MS);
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
            Some(Show::Note(it)) if p.pill.contains(dx, dy) => Some((it.clone(), p.on_step(x, y))),
            _ => None,
        }
    })
    .flatten();
    let Some((it, on_step)) = note else { return };
    if right {
        with_app(|a| {
            if !a.toast.over && !a.toast.menu {
                a.toast.stop_time();
            }
            a.toast.menu = true;
        });
        // It is not taken away under its menu.
        if !super::notif::menu(it, || go_on(Kind::Toast), menu_closed) {
            menu_closed();
        }
    } else if on_step {
        super::steps::take(&it);
        go_on(kind);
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
            p.resume_time();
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
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_point(lparam);
            if kind == Kind::Toast || !on_drag(x, y) {
                on_move(kind);
            }
            if kind == Kind::Toast {
                on_button(x, y);
            }
            LRESULT(0)
        }
        // WM_MOUSELEAVE
        0x02A3 => {
            on_leave(kind);
            LRESULT(0)
        }
        // Screens came, went or changed, or it was moved to one of another scaling: it is drawn anew for where it belongs.
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            if with_app(|a| visible(of(a, kind))).unwrap_or(false) {
                gdi::invalidate(hwnd);
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_at_once_do_not_take_minutes() {
        for set in [4000, 6000, 10_000, 20_000] {
            assert_eq!(stays(set, 1), set, "alone it has its time");
            // All of `n` that came at once, one after the other.
            let whole = |n: usize| (1..=n).map(|waiting| stays(set, waiting)).sum::<u32>();
            assert!(whole(10) <= 50_000 && whole(30) <= 80_000, "{} and {}", whole(10), whole(30));
        }
        assert!(stays(4000, 2) == 4000 && stays(20_000, 2) == 4000 && stays(20_000, 9) >= 1000);
    }

    #[test]
    fn nothing_is_covered_on_any_screen() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        // A main screen and others beside and above it; a bar and a dock at all four sides, at several scalings.
        for (s, k) in [(r(0, 0, 2880, 1800), 2.0), (r(2880, -200, 6720, 1960), 3.0), (r(-1920, -1080, 0, 0), 1.0)] {
            let px = |v: f32| (v * k) as i32;
            for inset in [[0.0, 38.0, 0.0, 60.0], [60.0, 0.0, 38.0, 0.0], [0.0; 4]].map(|i| i.map(px)) {
                let free = r(s.left + inset[0], s.top + inset[1], s.right - inset[2], s.bottom - inset[3]);
                for top in [true, false] {
                    for side in [-1, 0, 1] {
                        for under in [0, px(74.0)] {
                            let (w, h) = (px(420.0), px(64.0));
                            let (x, y) = spot(s, inset, (top, side), (w, h), px(GAP), under);
                            let clear = x >= free.left + px(GAP) && y >= free.top + px(GAP) && x + w <= free.right - px(GAP) && y + h <= free.bottom - px(GAP);
                            assert!(clear, "{s:?} {inset:?} {top} {side}: {x}, {y}");
                            // And where it was asked for.
                            assert_eq!(y + h / 2 < (s.top + s.bottom) / 2, top);
                            assert_eq!((x + w / 2 - (s.left + s.right) / 2).signum(), side);
                        }
                    }
                }
            }
        }
    }
}
