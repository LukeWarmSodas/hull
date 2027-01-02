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
/// A heading of an app's own.
const TITLE: f32 = 24.0;
/// The picture of an app's own row.
const PICTURE: f32 = 16.0;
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
    /// A heading over rows an app gave, and one of these, with its own picture (None: not there yet; or it has none).
    Head(String),
    Own { id: u32, label: String, picture: Option<Option<Picture>> },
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

    /// What choosing it says. None: it cannot be chosen. Pure.
    fn id(&self) -> Option<u32> {
        match self {
            Entry::Item { id, .. } | Entry::Own { id, .. } => Some(*id),
            Entry::Sep | Entry::Head(_) => None,
        }
    }

    fn height(&self) -> f32 {
        match self {
            Entry::Sep => SEP,
            Entry::Head(_) => TITLE,
            _ => ROW,
        }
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
    pub surf: Surface,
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
    /// Which of all menus it is, for what comes late.
    serial: u32,
    /// Where it opened.
    at: At,
    /// Rows that came after it opened: which, whether above the others, and how far it has grown for them.
    late: Option<(std::ops::Range<usize>, bool)>,
    grown: Tween,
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
            serial: 0,
            at: At::Point(0, 0),
            late: None,
            grown: Tween::new(1.0),
        }
    }
}

/// How far below its header the menu what comes after these entries begins. Pure.
fn below(entries: &[Entry]) -> f32 {
    entries.iter().map(Entry::height).sum::<f32>()
}

/// How much there is of a row that the growing menu's edge has passed by this much. Pure.
fn passed(by: f32) -> f32 {
    const FADE: f32 = 12.0;
    ((by + FADE) / FADE).clamp(0.0, 1.0)
}

/// How high the header is over a line like this. Pure.
fn head(line: &str) -> f32 {
    if line.is_empty() { HEAD.1 } else { HEAD.0 }
}

fn name_t() -> Text {
    Text::strong()
}
fn title_t() -> Text {
    Text::caption().selected(true)
}
fn line_t() -> Text {
    Text::caption()
}

/// Where the header's words begin: over the rows', or beside the larger logo two lines have room for.
fn head_words(line: &str) -> f32 {
    PAD + WORDS + if line.is_empty() { 0.0 } else { 4.0 }
}

/// How wide it is with these: every row is read whole when there is room.
fn width((name, line, _): &(String, String, Option<Mark>), entries: &[Entry]) -> f32 {
    let rows = entries.iter().map(|e| match e {
        Entry::Sep => 0.0,
        Entry::Head(s) => PAD * 2.0 + 10.0 + AFTER + draw::measure(s, &title_t()),
        Entry::Own { label, .. } => PAD * 2.0 + WORDS + AFTER + draw::measure(label, &Text::strong()),
        // Measured as it is when chosen, which is a little wider.
        Entry::Item { label, on, .. } => PAD * 2.0 + WORDS + AFTER + draw::measure(label, &Text::strong()) + if *on { TICK } else { 0.0 },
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
        At::Point(..) => super::touch::fit(hwnd),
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
        m.serial = m.serial.wrapping_add(1);
        (m.at, m.late) = (at, None);
        m.grown.set(1.0);
        m.arrive = Cascade::begin(30);
        m.t.set(0.0);
        m.t.to(1.0, if anim::reduced() { 120 } else { 320 }, Curve::Settle);
        render(a);
    });
    draw::show(hwnd, true, true);
    crate::sys::tasks::activate(hwnd);
}

/// The menu that is open.
pub fn shown() -> Option<u32> {
    with_app(|a| a.menu.open.then_some(a.menu.serial)).flatten()
}

/// Where rows that come late go: above the others where the menu stands on a dock at the bottom (or has no room below), else
/// below them. The others stay where they are. `y`: its top, `old` and `new`: its height without and with them, `room`: how
/// far up and down it may go. None: it fits neither way. Pure.
fn grows(stands: bool, y: i32, old: i32, new: i32, room: (i32, i32)) -> Option<bool> {
    let (up, down) = (y + old - new >= room.0, y + new <= room.1);
    match (stands, up, down) {
        (true, true, _) | (false, true, false) => Some(true),
        (_, _, true) => Some(false),
        _ => None,
    }
}

/// Rows for the menu `serial`, if it is still open: it grows for them, and what it has stays where it is.
pub fn add(serial: u32, entries: Vec<Entry>) {
    with_app(|a| {
        let m = &mut a.menu;
        if !m.open || m.serial != serial || m.late.is_some() {
            return;
        }
        let (stands, screen) = match m.at {
            At::Bar(a) => (a.edge == super::config::Edge::Bottom, a.screen),
            At::Point(x, y) => (false, gdi::monitor_at(x, y)),
        };
        let (old, more) = (head(&m.header.1) + below(&m.entries) + PAD, below(&entries) + SEP);
        let (old, new, gap) = (m.surf.px(old), m.surf.px(old + more), m.surf.px(super::screens::GAP));
        let Some(up) = grows(stands, m.origin.1 + m.surf.px(M), old, new, (screen.top + gap, screen.bottom - gap)) else { return };
        let n = entries.len() + 1;
        if up {
            m.entries.splice(0..0, entries.into_iter().chain([Entry::Sep]));
            m.sel = m.sel.map(|i| i + n);
            m.pressed = m.pressed.map(|i| i + n);
            m.origin.1 -= new - old;
            m.late = Some((0..n, true));
        } else {
            let from = m.entries.len();
            m.entries.extend([Entry::Sep].into_iter().chain(entries));
            m.late = Some((from..from + n, false));
        }
        // The light is under the same row, which has another place in the window now.
        m.glow = Glow::new();
        m.keyed = true;
        m.grown.set(0.0);
        m.grown.to(1.0, 260, Curve::Settle);
        gdi::invalidate(m.hwnd);
    });
}

/// The picture of one of the app's own rows has come.
pub fn picture(serial: u32, id: u32, p: Option<Picture>) {
    with_app(|a| {
        let m = &mut a.menu;
        if !m.open || m.serial != serial {
            return;
        }
        if let Some(Entry::Own { picture, .. }) = m.entries.iter_mut().find(|e| matches!(e, Entry::Own { id: i, .. } if *i == id)) {
            *picture = Some(p);
            gdi::invalidate(m.hwnd);
        }
    });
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

/// Whether a row is chosen.
pub fn chosen() -> bool {
    with_app(|a| a.menu.sel.is_some()).unwrap_or(false)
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
    // While it grows for what came late, its edge is on its way there: the upper one, or the lower one.
    let late = m.late.clone();
    let short = late.as_ref().map_or(0.0, |(r, _)| below(&entries[r.clone()]) * (1.0 - m.grown.value()));
    let down = if late.as_ref().is_some_and(|l| l.1) { short } else { 0.0 };
    let whole = top + below(&entries) + PAD;
    let h = whole - short;
    let reduced = anim::reduced();
    let (fx, fy) = m.from;
    let slide = m.slide;
    let arrive = m.arrive;
    let mut rows = Vec::new();
    m.glow.to(sel.map(|i| M + top + below(&m.entries[..i])), m.keyed);
    let (gy, lit) = m.glow.seen();
    m.surf.draw(w + M * 2.0, whole + M * 2.0, |c| {
        // Grows out of the tile: from 96 % at the edge nearest it.
        let s = if reduced { 1.0 } else { anim::grow(t) };
        c.with_transform(s, fx, fy, 0.0, 0.0, |c| {
            c.panel(M, M + down, w, h, round::SMALL);
            // Header: the app's logo and name over the rows' icons and names, with a quieter line under it when there is one.
            let small = line.is_empty();
            let icon_sz = if small { 20.0 } else { 26.0 };
            let hx = M + PAD + 17.0 - icon_sz / 2.0;
            let iy = M + down + if small { PAD + 4.0 } else { PAD + 5.0 };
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
                c.text(&name, tx, M + down + 6.0, tw, 20.0, &name_t());
                c.text(&line, tx, M + down + 23.0, tw, 18.0, &line_t());
            }
            let g = R::new(M + PAD, gy, w - PAD * 2.0, ROW);
            let gs = if pressed.is_some() && pressed == sel { 0.98 } else { 1.0 };
            c.with_transform(gs, g.cx(), g.cy(), 0.0, 0.0, |c| c.rrect(g.x, g.y, g.w, g.h, round::ROW, theme::fill_sel().alpha(lit)));
            let mut y = M + top;
            for (i, e) in entries.iter().enumerate() {
                let r = R::new(M + PAD, y, w - PAD * 2.0, e.height());
                y += r.h;
                if matches!(e, Entry::Sep) {
                    continue;
                }
                let on = sel == Some(i);
                let ps = if pressed == Some(i) { 0.98 } else { 1.0 };
                // What came late is there once the edge, and the header with it, has passed it.
                let came = match &late {
                    Some((l, up)) if l.contains(&i) => passed(if *up { r.y - (M + down + top) } else { M + h - PAD - r.bottom() }),
                    _ => 1.0,
                };
                let come = arrive.of(i);
                let words = Text::body().selected(on);
                c.with_transform(ps, r.cx(), r.cy(), 0.0, (1.0 - come) * 8.0, |c| c.veiled(come * came, |c| match e {
                    Entry::Sep => {}
                    Entry::Head(s) => c.text(s, r.x + 10.0, r.y + 2.0, r.w - 14.0, r.h - 2.0, &title_t()),
                    Entry::Own { label, picture, .. } => {
                        match picture {
                            Some(Some(p)) => c.picture(p, r.x + 17.0 - PICTURE / 2.0, r.cy() - PICTURE / 2.0, PICTURE, 1.0),
                            Some(None) => c.icon(draw::icon::WINDOW, r.x + 17.0, r.cy(), 15.0, theme::muted(), 1.7),
                            None => {}
                        }
                        c.text(label, r.x + WORDS, r.y + 0.5, r.w - WORDS - 4.0, r.h, &words);
                    }
                    Entry::Item { icon, label, on: ticked, .. } => {
                        c.icon(icon, r.x + 17.0, r.cy(), 15.0, if on { theme::text() } else { theme::muted() }, 1.7);
                        c.text(label, r.x + WORDS, r.y + 0.5, r.w - WORDS - 4.0 - if *ticked { TICK } else { 0.0 }, r.h, &words);
                        if *ticked {
                            c.icon(draw::icon::CHECK, r.right() - 14.0, r.cy(), 13.0, theme::accent(), 2.0);
                        }
                    }
                }));
                if e.id().is_some() {
                    rows.push((r, i));
                }
            }
        });
    });
    m.rows = rows;
    let (dx, dy) = if reduced { (0, 0) } else { (m.surf.px(slide.0 * (1.0 - t)), m.surf.px(slide.1 * (1.0 - t))) };
    m.surf.present(m.origin.0 + dx, m.origin.1 + dy, t);
    if !m.t.done() || m.glow.moving() || m.arrive.moving() || !m.grown.done() {
        anim::frame(m.hwnd);
    }
}

pub fn on(x: i32, y: i32) -> bool {
    row_at(x, y).is_some()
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
        let id = a.menu.entries.get(i)?.id()?;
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
            if a.menu.entries[i as usize].id().is_some() {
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
    fn what_comes_late_moves_nothing() {
        // A menu 200 high that gets 150 more, on a screen from 0 to 1000.
        let of = |stands, y| grows(stands, y, 200, 350, (8, 992));
        assert_eq!(of(true, 700), Some(true), "on the dock at the bottom it grows upwards");
        assert_eq!(of(false, 60), Some(false), "below a dock at the top, downwards");
        assert_eq!(of(false, 780), Some(true), "no room below");
        assert_eq!(of(true, 100), Some(false), "no room above");
        assert_eq!(grows(true, 100, 200, 990, (8, 992)), None, "no room at all: it stays as it is");
        assert_eq!([passed(0.0), passed(40.0), passed(-12.0), passed(-90.0)], [1.0, 1.0, 0.0, 0.0], "all there when it has grown");
    }

    #[test]
    fn opens_at_the_pointer_and_stays_on_screen() {
        let s = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        assert_eq!(at_point((100, 100), s, 200, 300, 8), (100, 100));
        assert_eq!(at_point((950, 700), s, 200, 300, 8), (750, 400), "no room: the other way");
        assert_eq!(at_point((2, 2), s, 200, 300, 8), (8, 8));
    }
}
