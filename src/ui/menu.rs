//! Hull's own small menu, opened from what was clicked: a tile or an item on the dock or the bar, or a control. A header
//! with a logo or an icon and a name, then rows with an icon each (a tick when it is what is on now). It grows out of the tile it belongs to and fades (only fades with reduced motion);
//! arrows, Enter and Esc work, and a click anywhere else closes it.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{self, Cascade, Curve, Glow, Tween};
use super::draw::{self, R, Surface, Text, round, theme};
use super::{App, gdi, with_app};
use crate::sys::tasks::Picture;
use crate::util;

/// It is as wide as what it says, between these.
const W: (f32, f32) = (148.0, 260.0);
const ROW: f32 = 30.0;
/// The space between two groups.
const SEP: f32 = 8.0;
const PAD: f32 = 6.0;
/// The header, with the space under it: with a line under the name, and without.
const HEAD: (f32, f32) = (46.0, 36.0);
/// Where a row's words begin, and the room after them (a tick needs more).
const WORDS: f32 = 34.0;
const AFTER: f32 = 12.0;
const TICK: f32 = 20.0;
/// Room around the panel for its shadow.
const M: f32 = 26.0;

#[derive(Clone, Debug)]
pub enum Entry {
    Item { id: u32, icon: &'static str, label: String, on: bool },
    Sep,
}

/// What a menu's header shows.
#[derive(Clone)]
pub enum Mark {
    Picture(Picture),
    Icon(&'static str),
    /// An app's own logo.
    Logo(std::sync::Arc<crate::sys::image::Image>),
}

/// Where a menu opens.
#[derive(Clone, Copy)]
pub enum At {
    /// From an item on a bar or the dock.
    Bar(super::screens::Anchor),
    /// At a screen point (pixels), down and to the right of it when there is room.
    Point(i32, i32),
}

impl Entry {
    pub fn item(id: u32, icon: &'static str, label: impl Into<String>) -> Entry {
        Entry::Item { id, icon, label: label.into(), on: false }
    }

    /// A choice, ticked when it is the one now.
    pub fn choice(id: u32, icon: &'static str, label: impl Into<String>, on: bool) -> Entry {
        Entry::Item { id, icon, label: label.into(), on }
    }
}

type Pick = Box<dyn FnOnce(u32)>;
type Closed = Box<dyn FnOnce()>;

pub struct Menu {
    pub hwnd: HWND,
    pub open: bool,
    surf: Surface,
    t: Tween,
    header: (String, String, Option<Mark>),
    entries: Vec<Entry>,
    sel: Option<usize>,
    /// The light on the chosen row, and whether a key chose it.
    glow: Glow,
    keyed: bool,
    pressed: Option<usize>,
    rows: Vec<(R, usize)>,
    w: f32,
    origin: (i32, i32),
    /// Where it grows from, in its own DIPs (the middle of the tile's edge).
    from: (f32, f32),
    /// Which way that is from its resting place (pixels it slides).
    slide: (f32, f32),
    /// Its rows, one after the other.
    arrive: Cascade,
    pick: Option<Pick>,
    closed: Option<Closed>,
}

impl Menu {
    pub fn create() -> Menu {
        let class = gdi::register_class("HullMenu", Some(proc_));
        let hwnd = draw::layered_popup(class, WS_EX_TOPMOST | WS_EX_TOOLWINDOW);
        Menu {
            hwnd,
            open: false,
            surf: Surface::new(hwnd),
            t: Tween::new(0.0),
            header: Default::default(),
            entries: Vec::new(),
            sel: None,
            glow: Glow::new(),
            keyed: false,
            pressed: None,
            rows: Vec::new(),
            w: W.1,
            origin: (0, 0),
            from: (0.0, 0.0),
            slide: (0.0, 0.0),
            arrive: Cascade::over(),
            pick: None,
            closed: None,
        }
    }
}

/// How far below its header the menu what comes after these entries begins. Pure.
fn below(entries: &[Entry]) -> f32 {
    entries.iter().map(|e| if matches!(e, Entry::Sep) { SEP } else { ROW }).sum::<f32>()
}

/// How high the header is over a line like this. Pure.
fn head(line: &str) -> f32 {
    if line.is_empty() { HEAD.1 } else { HEAD.0 }
}

fn name_t() -> Text {
    Text::new(13.0, theme::text()).w(600)
}
fn line_t() -> Text {
    Text::new(11.5, theme::muted())
}

/// Where the header's words begin: over the rows', or beside the larger logo two lines have room for.
fn head_words(line: &str) -> f32 {
    PAD + WORDS + if line.is_empty() { 0.0 } else { 4.0 }
}

/// How wide it is with these: every row is read whole when there is room.
fn width((name, line, _): &(String, String, Option<Mark>), entries: &[Entry]) -> f32 {
    let rows = entries.iter().map(|e| match e {
        Entry::Sep => 0.0,
        // Measured as it is when chosen, which is a little wider.
        Entry::Item { label, on, .. } => PAD * 2.0 + WORDS + AFTER + draw::measure(label, &Text::new(13.0, theme::text()).w(500)) + if *on { TICK } else { 0.0 },
    });
    let top = head_words(line) + PAD + AFTER + draw::measure(name, &name_t()).max(draw::measure(line, &line_t()));
    rows.fold(top, f32::max).ceil().clamp(W.0, W.1)
}

/// Where a menu `w`×`h` goes when opened at a point: its corner there, kept on the screen `s`. Pure.
pub fn at_point((x, y): (i32, i32), s: RECT, w: i32, h: i32, gap: i32) -> (i32, i32) {
    let x = if x + w + gap <= s.right { x } else { x - w };
    let y = if y + h + gap <= s.bottom { y } else { y - h };
    (x.clamp(s.left + gap, (s.right - w - gap).max(s.left + gap)), y.clamp(s.top + gap, (s.bottom - h - gap).max(s.top + gap)))
}

/// Opens the menu. `header`: a name, a line under it and a logo or icon. `pick` gets the chosen row's id; `closed` runs
/// however it closes (after `pick`). Opened from a control (`At::Point`), the control centre stays open under it.
pub fn open(header: (String, String, Option<Mark>), entries: Vec<Entry>, at: At, pick: impl FnOnce(u32) + 'static, closed: impl FnOnce() + 'static) {
    close();
    let Some(hwnd) = with_app(|a| a.menu.hwnd) else { return };
    match at {
        At::Bar(_) => super::close_popups_except(hwnd),
        At::Point(..) => {}
    }
    with_app(|a| {
        let m = &mut a.menu;
        let (w, h) = (width(&header, &entries), head(&header.1) + below(&entries) + PAD);
        m.surf.go_to(&match at {
            At::Bar(a) => a.screen,
            At::Point(x, y) => gdi::monitor_at(x, y),
        });
        let (pw, ph) = (m.surf.px(w), m.surf.px(h));
        let gap = m.surf.px(super::screens::GAP);
        let (x, y) = match at {
            At::Bar(a) => {
                m.from = a.origin(w, h, M);
                m.slide = a.toward(anim::SLIDE);
                a.place(pw, ph, gap)
            }
            At::Point(px, py) => {
                let p = at_point((px, py), gdi::monitor_at(px, py), pw, ph, gap);
                m.from = (M + if p.0 < px - 4 { w } else { 0.0 }, M + if p.1 < py - 4 { h } else { 0.0 });
                m.slide = (0.0, 0.0);
                p
            }
        };
        m.origin = (x - m.surf.px(M), y - m.surf.px(M));
        m.w = w;
        m.header = header;
        m.entries = entries;
        m.sel = None;
        m.glow = Glow::new();
        m.pressed = None;
        m.pick = Some(Box::new(pick));
        m.closed = Some(Box::new(closed));
        m.open = true;
        m.arrive = Cascade::begin(30);
        m.t.set(0.0);
        m.t.to(1.0, if anim::reduced() { 120 } else { 320 }, Curve::Settle);
        render(a);
    });
    draw::show(hwnd, true, true);
    crate::sys::tasks::activate(hwnd);
}

/// Draws it once, unseen (see `warm`).
pub fn warm(a: &mut App) {
    if a.menu.open || !a.menu.t.done() {
        return;
    }
    a.menu.open = true;
    a.menu.t.set(1.0);
    render(a);
    a.menu.open = false;
    a.menu.t.set(0.0);
    render(a);
}

/// Closes it (the close animation runs; `closed` runs now).
pub fn close() {
    let closed = with_app(|a| {
        let m = &mut a.menu;
        if !m.open {
            return None;
        }
        m.open = false;
        m.pick = None;
        m.t.to(0.0, 110, Curve::Out);
        gdi::invalidate(m.hwnd);
        m.closed.take()
    })
    .flatten();
    if let Some(f) = closed {
        f();
    }
}

fn render(a: &mut App) {
    let m = &mut a.menu;
    let t = m.t.value();
    if !m.open && m.t.done() {
        gdi::hide(m.hwnd);
        if m.surf.w > 0 {
            m.surf.rest();
        }
        return;
    }
    let (sel, pressed) = (m.sel, m.pressed);
    let (name, line, logo) = m.header.clone();
    let entries = m.entries.clone();
    let (w, top) = (m.w, head(&line));
    let h = top + below(&entries) + PAD;
    let reduced = anim::reduced();
    let (fx, fy) = m.from;
    let slide = m.slide;
    let arrive = m.arrive;
    let mut rows = Vec::new();
    m.glow.to(sel.map(|i| M + top + below(&m.entries[..i])), m.keyed);
    let (gy, lit) = m.glow.seen();
    m.surf.draw(w + M * 2.0, h + M * 2.0, |c| {
        // Grows out of the tile: from 96 % at the edge nearest it.
        let s = if reduced { 1.0 } else { anim::grow(t) };
        c.with_transform(s, fx, fy, 0.0, 0.0, |c| {
            c.panel(M, M, w, h, round::SMALL);
            // Header: the app's logo and name over the rows' icons and names, with a quieter line under it when there is one.
            let small = line.is_empty();
            let icon_sz = if small { 20.0 } else { 26.0 };
            let hx = M + PAD + 17.0 - icon_sz / 2.0;
            let iy = M + if small { PAD + 4.0 } else { PAD + 5.0 };
            match logo {
                Some(Mark::Picture(p)) => c.picture(&p, hx, iy, icon_sz, 1.0),
                Some(Mark::Icon(i)) => {
                    c.rrect(hx, iy, icon_sz, icon_sz, round::CHIP, theme::fill());
                    c.icon(i, hx + icon_sz / 2.0, iy + icon_sz / 2.0, if small { 13.0 } else { 15.0 }, theme::text(), 1.8);
                }
                Some(Mark::Logo(l)) => c.logo_tile(&l, R::new(hx, iy, icon_sz, icon_sz), round::CHIP),
                None => c.letter_tile(&name, R::new(hx, iy, icon_sz, icon_sz), round::CHIP),
            }
            let tx = M + head_words(&line);
            let tw = w - head_words(&line) - PAD - 4.0;
            if small {
                c.text(&name, tx, iy, tw, icon_sz, &name_t());
            } else {
                c.text(&name, tx, M + 6.0, tw, 20.0, &name_t());
                c.text(&line, tx, M + 23.0, tw, 18.0, &line_t());
            }
            let g = R::new(M + PAD, gy, w - PAD * 2.0, ROW);
            let gs = if pressed.is_some() && pressed == sel { 0.98 } else { 1.0 };
            c.with_transform(gs, g.cx(), g.cy(), 0.0, 0.0, |c| c.rrect(g.x, g.y, g.w, g.h, round::ROW, theme::fill_sel().alpha(lit)));
            let mut y = M + top;
            for (i, e) in entries.iter().enumerate() {
                match e {
                    Entry::Sep => y += SEP,
                    Entry::Item { icon, label, on: ticked, .. } => {
                        let r = R::new(M + PAD, y, w - PAD * 2.0, ROW);
                        let on = sel == Some(i);
                        let ps = if pressed == Some(i) { 0.98 } else { 1.0 };
                        let come = arrive.of(i);
                        c.with_transform(ps, r.cx(), r.cy(), 0.0, (1.0 - come) * 8.0, |c| c.veiled(come, |c| {
                            c.icon(icon, r.x + 17.0, r.cy(), 15.0, if on { theme::text() } else { theme::muted() }, 1.7);
                            c.text(label, r.x + WORDS, r.y + 0.5, r.w - WORDS - 4.0 - if *ticked { TICK } else { 0.0 }, r.h, &Text::new(13.0, theme::text()).w(if on { 500 } else { 400 }));
                            if *ticked {
                                c.icon(draw::icon::CHECK, r.right() - 14.0, r.cy(), 13.0, theme::accent(), 2.0);
                            }
                        }));
                        rows.push((r, i));
                        y += ROW;
                    }
                }
            }
        });
    });
    m.rows = rows;
    let (dx, dy) = if reduced { (0, 0) } else { (m.surf.px(slide.0 * (1.0 - t)), m.surf.px(slide.1 * (1.0 - t))) };
    m.surf.present(m.origin.0 + dx, m.origin.1 + dy, t);
    if !m.t.done() || m.glow.moving() || m.arrive.moving() {
        anim::frame(m.hwnd);
    }
}

fn row_at(x: i32, y: i32) -> Option<usize> {
    with_app(|a| {
        let (dx, dy) = a.menu.surf.dip(x, y);
        a.menu.rows.iter().find(|(r, _)| r.contains(dx, dy)).map(|(_, i)| *i)
    })
    .flatten()
}

fn run(i: usize) {
    let picked = with_app(|a| {
        let id = match a.menu.entries.get(i) {
            Some(Entry::Item { id, .. }) => *id,
            _ => return None,
        };
        a.menu.pick.take().map(|f| (f, id))
    })
    .flatten();
    close();
    if let Some((f, id)) = picked {
        f(id);
    }
}

fn step(delta: i32) {
    with_app(|a| {
        let n = a.menu.entries.len() as i32;
        if n == 0 {
            return;
        }
        let mut i = a.menu.sel.map(|s| s as i32).unwrap_or(if delta > 0 { -1 } else { n });
        for _ in 0..n {
            i = (i + delta).rem_euclid(n);
            if !matches!(a.menu.entries[i as usize], Entry::Sep) {
                break;
            }
        }
        (a.menu.sel, a.menu.keyed) = (Some(i as usize), true);
        gdi::invalidate(a.menu.hwnd);
    });
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(render);
            LRESULT(0)
        }
        WM_NCHITTEST => draw::panel_hit(hwnd, lparam, M),
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_point(lparam);
            let r = row_at(x, y);
            let changed = with_app(|a| {
                let c = a.menu.sel != r;
                if c {
                    (a.menu.sel, a.menu.keyed) = (r, false);
                }
                c
            });
            if changed == Some(true) {
                gdi::invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            let (x, y) = util::lparam_point(lparam);
            let r = row_at(x, y);
            if r.is_none() {
                // Outside the panel (its shadow margin): as a click elsewhere.
                close();
                return LRESULT(0);
            }
            with_app(|a| a.menu.pressed = r);
            gdi::invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = util::lparam_point(lparam);
            let pressed = with_app(|a| a.menu.pressed.take()).flatten();
            gdi::invalidate(hwnd);
            if let Some(i) = row_at(x, y).filter(|i| Some(*i) == pressed) {
                run(i);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            match wparam.0 {
                0x1B => close(),
                0x26 => step(-1),
                0x28 | 0x09 => step(1),
                0x0D | 0x20 => {
                    if let Some(i) = with_app(|a| a.menu.sel).flatten() {
                        run(i);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if util::loword(wparam.0) as u32 == WA_INACTIVE {
                close();
            }
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_at_the_pointer_and_stays_on_screen() {
        let s = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        assert_eq!(at_point((100, 100), s, 200, 300, 8), (100, 100));
        assert_eq!(at_point((950, 700), s, 200, 300, 8), (750, 400), "no room: the other way");
        assert_eq!(at_point((2, 2), s, 200, 300, 8), (8, 8));
    }
}
