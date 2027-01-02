//! A screenshot that was just taken: it waits under the top bar for a few seconds, as a small card. Drag it into any
//! window, draw on it, save it, or let it go. It is on the clipboard either way: Windows put it there.
//!
//! Hull hears of one when Windows' Snipping Tool (or the Print Screen key) puts a picture on the clipboard. It is only in
//! memory until it is dragged somewhere or saved; the file a drag makes is Hull's own and goes at the next start.
//!
//! Files that have just arrived in the Downloads folder (see `downloads`) wait on the same card: to drag, open, or show in
//! their folder. A screenshot comes first, and they wait until its card is gone.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{self, Presence};
use super::draw::{self, Canvas, R, Surface, Text, icon, round, theme};
use super::downloads::File;
use super::{App, config, gdi, island, spawn, ui_call, with_app};
use crate::sys::clip::{self, Copied};
use crate::sys::image::{self, Image};
use crate::sys::pen::{self, Stroke, Tool};
use crate::util;

const M: f32 = 26.0;
const PAD: f32 = 14.0;
const W: f32 = 340.0;
const H: f32 = 100.0;
const PIC: f32 = 120.0;
/// The place of a file's picture, and how large its icon is in it.
const FILE_PIC: f32 = H - PAD * 2.0;
const FILE_ICON: f32 = 48.0;
/// How long it waits, and how often that is looked at.
const STAYS: Duration = Duration::from_secs(7);
const TIMER_GO: usize = 1;

/// The colours to draw with.
const INKS: [u32; 6] = [0xff453a, 0xffd60a, 0x32d74b, 0x3b9dff, 0xffffff, 0x111114];
const TOOLS: [(Tool, &str); 4] = [(Tool::Pen, icon::PENCIL), (Tool::Marker, icon::MARKER), (Tool::Arrow, icon::ARROW), (Tool::Box, icon::SQUARE)];
/// Under the picture: the tools, and the room around them.
const TOOL: f32 = 34.0;
const BAR: f32 = 12.0 + TOOL + PAD;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Picture,
    Draw,
    Save,
    Folder,
    Close,
    Tool(usize),
    Ink(usize),
    Undo,
    Copy,
}

/// The picture as a file (PNG), its size, and a small one for the card.
struct Shot {
    png: Arc<Vec<u8>>,
    size: (u32, u32),
    small: Arc<Image>,
}

/// Files that arrived, and the picture of the one that came last: its own (true) or its program's icon.
struct Files {
    all: Vec<File>,
    pic: Option<(Arc<Image>, bool)>,
}

impl Files {
    /// More of them came: one that came again is there once. Pure.
    fn add(&mut self, more: Files) {
        self.all.retain(|f| more.all.iter().all(|m| m.path != f.path));
        self.all.extend(more.all);
        self.pic = more.pic.or(self.pic.take());
    }

    /// What the card says: the name or how many, and how big. Pure.
    fn said(&self) -> (String, String) {
        let size = crate::sys::load::size(self.all.iter().map(|f| f.size).sum());
        match self.all.as_slice() {
            [one] => (one.name().to_string(), size),
            all => (format!("{} files", all.len()), format!("{size} together")),
        }
    }
}

/// A file's name in no more than `w`: what is too much goes from its middle, so that how it ends is still there. Pure but for
/// the `measure` it is given.
fn shortened(name: &str, w: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(name) <= w {
        return name.to_string();
    }
    let all: Vec<char> = name.chars().collect();
    let end = name.rfind('.').map_or(0, |i| name[i..].chars().count()).clamp(4, 8) + 3;
    let tail: String = all[all.len().saturating_sub(end)..].iter().collect();
    let of = |n: usize| format!("{}…{tail}", all[..n].iter().collect::<String>().trim_end());
    let most = (0..=all.len().saturating_sub(end)).rev().find(|n| measure(&of(*n)) <= w);
    of(most.unwrap_or(0))
}

/// The window to draw in.
struct Edit {
    /// The picture as it was taken: another screenshot may come meanwhile.
    png: Arc<Vec<u8>>,
    shown: Arc<Image>,
    /// Where the picture is, and how many of its pixels one DIP is.
    at: R,
    per: f32,
    strokes: Vec<Stroke>,
    tool: usize,
    ink: usize,
    drawing: bool,
}

pub struct Capture {
    pub hwnd: HWND,
    surf: Surface,
    pres: Presence,
    shot: Option<Shot>,
    /// Files instead of a screenshot, and those that wait for a screenshot's card to go.
    files: Option<Files>,
    later: Option<Files>,
    until: Option<Instant>,
    hover: Option<Hit>,
    pressed: Option<(Hit, (i32, i32))>,
    hits: Vec<(R, Hit)>,
    edit_hwnd: HWND,
    edit_surf: Surface,
    edit: Option<Edit>,
    edit_hits: Vec<(R, Hit)>,
    edit_hover: Option<Hit>,
}

impl Capture {
    pub fn create() -> Capture {
        let hwnd = draw::layered_popup(gdi::register_class("HullCapture", Some(proc_)), WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW);
        let edit_hwnd = draw::layered_popup(gdi::register_class("HullCaptureEdit", Some(edit_proc)), WS_EX_TOPMOST);
        Capture {
            hwnd,
            surf: Surface::new(hwnd),
            pres: Presence::new(),
            shot: None,
            files: None,
            later: None,
            until: None,
            hover: None,
            pressed: None,
            hits: Vec::new(),
            edit_hwnd,
            edit_surf: Surface::new(edit_hwnd),
            edit: None,
            edit_hits: Vec::new(),
            edit_hover: None,
        }
    }
}

/// Whether a card shows or has only just gone: Snipping Tool's own notification would say the same.
pub fn just_shown() -> bool {
    LAST.with(|l| l.borrow().is_some_and(|t: Instant| t.elapsed() < Duration::from_secs(12)))
}

thread_local! {
    static LAST: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

/// Whether what is on the clipboard was put there by whoever takes screenshots. Asked for its program only, not for what it is.
fn from_a_screenshot() -> bool {
    // Pressed since the clipboard last changed. Asked every time, so that a press of long ago is not taken for this one.
    let print_screen = unsafe { GetAsyncKeyState(0x2C) } != 0;
    match clip::owner() {
        Some(h) => {
            let exe = util::process_path(util::window_pid(h)).unwrap_or_default().to_lowercase();
            ["snippingtool.exe", "screenclippinghost.exe", "screensketch.exe"].contains(&util::file_name(&exe))
        }
        // Print Screen itself: nobody's, and the key was just pressed.
        None => print_screen,
    }
}

/// The clipboard changed.
pub fn on_update() {
    if !from_a_screenshot() || !config::get().island_shows("shots") {
        return;
    }
    LAST.with(|l| *l.borrow_mut() = Some(Instant::now()));
    spawn("hull-screenshot", || {
        std::thread::sleep(Duration::from_millis(60));
        let Some(Copied::Picture(bytes)) = clip::read() else { return };
        let png = if bytes.starts_with(b"\x89PNG") { Some(bytes) } else { image::to_png(&bytes) };
        let Some(png) = png else { return };
        let (Some(size), Some(small)) = (image::size(&png), image::decode(&png, 480)) else { return };
        ui_call(move || show(Shot { png: Arc::new(png), size, small }));
    });
}

fn show(s: Shot) {
    let hwnd = with_app(|a| {
        let c = &mut a.capture;
        if let Some(f) = c.files.take() {
            c.later = Some(f);
        }
        c.shot = Some(s);
        (c.hover, c.pressed) = (None, None);
        begin(a)
    });
    watch(hwnd);
}

/// Files arrived: on a card of their own, on the one that shows some already, or after the screenshot that is there.
pub fn show_files(all: Vec<File>, pic: Option<(Arc<Image>, bool)>) {
    let hwnd = with_app(|a| {
        let c = &mut a.capture;
        let waits = c.pres.open && c.shot.is_some();
        // What is on its way out is not added to.
        let to = if waits { &mut c.later } else { if !c.pres.open { c.files = None }; &mut c.files };
        let new = Files { all, pic };
        match to {
            Some(f) => f.add(new),
            None => *to = Some(new),
        }
        if waits {
            return None;
        }
        c.shot = None;
        Some(begin(a))
    })
    .flatten();
    watch(hwnd);
}

/// The card comes, or has its time anew.
fn begin(a: &mut App) -> HWND {
    a.capture.until = Some(Instant::now() + STAYS);
    a.capture.pres.show(!anim::reduced());
    render(a);
    a.capture.hwnd
}

fn watch(hwnd: Option<HWND>) {
    if let Some(h) = hwnd {
        draw::show(h, true, false);
        unsafe {
            let _ = SetTimer(Some(h), TIMER_GO, 400, None);
        }
    }
}

pub fn close() {
    with_app(|a| {
        let c = &mut a.capture;
        unsafe {
            let _ = KillTimer(Some(c.hwnd), TIMER_GO);
        }
        if c.pres.open {
            c.pres.hide(true);
            gdi::invalidate(c.hwnd);
        }
        (c.shot, c.files) = (None, None);
    });
    // Those that waited for it.
    if let Some(f) = with_app(|a| a.capture.later.take()).flatten() {
        show_files(f.all, f.pic);
    }
}

fn button(c: &mut Canvas, r: R, ic: &'static str, hot: bool) {
    c.card(r, round::ROW, hot, 0.0);
    c.icon(ic, r.cx(), r.cy(), 16.0, theme::text(), 1.8);
}

/// One of the tools to draw with: only the one in hand lies on something.
fn tool_button(c: &mut Canvas, r: R, ic: &'static str, hot: bool, on: bool) {
    if hot || on {
        c.rrect(r.x, r.y, r.w, r.h, round::ROW, if on { theme::fill_sel().alpha(1.4) } else { theme::fill() });
    }
    c.icon(ic, r.cx(), r.cy(), 16.0, if hot || on { theme::text() } else { theme::muted() }, 1.8);
}

fn render(a: &mut App) {
    let area = super::free_area();
    let c = &mut a.capture;
    let hwnd = c.hwnd;
    if c.pres.gone() || c.shot.is_none() && c.files.is_none() && !c.pres.moving() {
        gdi::hide(hwnd);
        c.surf.rest();
        return;
    }
    let k = c.pres.t.value();
    let mut hits = Vec::new();
    let hover = c.hover;
    let shot = c.shot.as_ref().map(|s| (s.small.clone(), s.size));
    let files = c.files.as_ref().map(|f| (f.pic.clone(), f.said().0, f.said().1, f.all.len() > 1));
    c.surf.draw(W + M * 2.0, H + M * 2.0, |cv| {
        cv.with_transform(1.0, 0.0, 0.0, 0.0, -8.0 * (1.0 - k), |cv| {
            cv.panel(M, M, W, H, draw::round::PANEL);
            if let Some((pic, name, size, several)) = &files {
                draw_files(cv, pic.as_ref(), name, size, *several, hover, &mut hits);
            }
            let Some((img, size)) = &shot else { return };
            let well = R::new(M + PAD, M + PAD, PIC, H - PAD * 2.0);
            let f = (well.w / img.w as f32).min(well.h / img.h as f32);
            let (w, h) = (img.w as f32 * f, img.h as f32 * f);
            let r = R::new(well.cx() - w / 2.0, well.cy() - h / 2.0, w, h);
            // Only a picture of quite another shape needs something behind it.
            if w < well.w * 0.88 || h < well.h * 0.88 {
                cv.card(well, round::ROW, false, 0.0);
            }
            cv.image(img, r, round::CHIP, 1.0);
            let x = well.right() + 14.0;
            cv.text("Screenshot", x, M + 11.0, 120.0, 20.0, &Text::new(13.0, theme::text()).w(600));
            cv.text(&format!("{} × {}", size.0, size.1), x, M + 27.0, 120.0, 22.0, &Text::new(11.5, theme::muted()).num());
            for (i, (h, ic)) in [(Hit::Draw, icon::PENCIL), (Hit::Save, icon::SAVE)].into_iter().enumerate() {
                let b = R::new(x + i as f32 * 38.0, M + H - PAD - 32.0, 32.0, 32.0);
                button(cv, b, ic, hover == Some(h));
                hits.push((b, h));
            }
            cv.text("Drag it anywhere", x + 80.0, M + H - PAD - 32.0, W - (x + 80.0 - M) - 6.0, 32.0, &Text::new(11.0, theme::muted()));
            draw_close(cv, hover, &mut hits);
        });
    });
    c.hits = hits;
    let s = &c.surf;
    let (x, y) = ((area.left + area.right - s.px(W)) / 2 - s.px(M), area.top + s.px(super::screens::GAP) - s.px(M));
    c.surf.present(x, y, k);
    if c.pres.moving() {
        anim::frame(hwnd);
    }
}

/// The card's cross, and what the rest of it is for.
fn draw_close(cv: &mut Canvas, hover: Option<Hit>, hits: &mut Vec<(R, Hit)>) {
    let b = R::new(M + W - 38.0, M + 12.0, 26.0, 26.0);
    if hover == Some(Hit::Close) {
        cv.rrect(b.x, b.y, b.w, b.h, round::ROW, theme::fill_hover());
    }
    cv.icon(icon::CLOSE, b.cx(), b.cy(), 11.0, theme::muted(), 1.8);
    hits.push((b, Hit::Close));
    hits.push((R::new(M, M, W, H), Hit::Picture));
}

/// The card of files that arrived.
fn draw_files(cv: &mut Canvas, pic: Option<&(Arc<Image>, bool)>, name: &str, size: &str, several: bool, hover: Option<Hit>, hits: &mut Vec<(R, Hit)>) {
    let well = R::new(M + PAD, M + PAD, FILE_PIC, FILE_PIC);
    let room = if pic.is_some_and(|p| p.1) { FILE_PIC } else { FILE_ICON };
    match pic {
        Some((img, own)) => {
            let f = (room / img.w as f32).min(room / img.h as f32);
            let (w, h) = (img.w as f32 * f, img.h as f32 * f);
            if w < well.w * 0.88 || h < well.h * 0.88 {
                cv.card(well, round::ROW, false, 0.0);
            }
            cv.image(img, R::new(well.cx() - w / 2.0, well.cy() - h / 2.0, w, h), if *own { round::CHIP } else { 0.0 }, 1.0);
        }
        None => {
            cv.card(well, round::ROW, false, 0.0);
            cv.icon(icon::FOLDER, well.cx(), well.cy(), 26.0, theme::muted(), 1.7);
        }
    }
    let x = well.right() + 14.0;
    let t = Text::new(13.0, theme::text()).w(600);
    let w = M + W - 44.0 - x;
    cv.text(&shortened(name, w, |s| draw::measure(s, &t)), x, M + 11.0, w + 2.0, 20.0, &t);
    cv.text(size, x, M + 27.0, w, 22.0, &Text::new(11.5, theme::muted()).num());
    let b = R::new(x, M + H - PAD - 32.0, 32.0, 32.0);
    button(cv, b, icon::FOLDER, hover == Some(Hit::Folder));
    hits.push((b, Hit::Folder));
    let say = if several { "Drag them anywhere" } else { "Click to open, or drag it" };
    cv.text(say, x + 42.0, b.y, M + W - 8.0 - (x + 42.0), 32.0, &Text::new(11.0, theme::muted()));
    draw_close(cv, hover, hits);
}

fn hit_at(x: i32, y: i32) -> Option<Hit> {
    with_app(|a| {
        let (dx, dy) = a.capture.surf.dip(x, y);
        a.capture.hits.iter().find(|h| h.0.contains(dx, dy)).map(|h| h.1)
    })
    .flatten()
}

fn cursor() -> (i32, i32) {
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// "Screenshot 2026-12-26 093201.png".
fn file_name() -> String {
    let t = super::film::local_time();
    format!("Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}.png", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// It is dragged: into whatever takes a file. Over by the time this returns.
fn drag(hwnd: HWND) {
    let paths = match files() {
        Some(all) => all,
        None => {
            let Some(png) = with_app(|a| a.capture.shot.as_ref().map(|s| s.png.clone())).flatten() else { return };
            let Some(path) = crate::sys::files::hold(&file_name(), &png) else { return };
            vec![path]
        }
    };
    let ended = crate::sys::files::drag(hwnd, &paths);
    if ended == crate::sys::files::Ended::Dropped {
        close();
    }
}

/// The files on the card, if it has any.
fn files() -> Option<Vec<String>> {
    with_app(|a| a.capture.files.as_ref().map(|f| f.all.iter().map(|f| f.path.clone()).collect())).flatten()
}

/// A click on files: the one opens, several show in their folder.
fn open_files(paths: Vec<String>, in_folder: bool) {
    close();
    let Some(path) = paths.last().cloned() else { return };
    if in_folder || paths.len() > 1 {
        super::opening::start("the folder", Default::default(), move || crate::sys::apps::show_file(&path));
    } else {
        super::opening::start("the file", Default::default(), move || crate::sys::apps::open_file(&path));
    }
}

/// Into the user's own folder for them.
fn save(png: Arc<Vec<u8>>) {
    let name = file_name();
    spawn("hull-screenshot-save", move || {
        let dir = crate::sys::apps::known_folder(&windows::Win32::UI::Shell::FOLDERID_Screenshots).or_else(|| crate::sys::apps::known_folder(&windows::Win32::UI::Shell::FOLDERID_Pictures));
        let done = dir.is_some_and(|d| {
            let _ = std::fs::create_dir_all(&d);
            std::fs::write(d.join(name), &*png).is_ok()
        });
        ui_call(move || if done { island::hint(icon::SAVE, "Saved to Screenshots") } else { island::hint(icon::WARN, "It could not be saved") });
    });
}

fn act(h: Hit) {
    if let Some(paths) = files().filter(|_| matches!(h, Hit::Picture | Hit::Folder)) {
        return open_files(paths, h == Hit::Folder);
    }
    match h {
        Hit::Draw | Hit::Picture => edit(),
        Hit::Save => {
            if let Some(png) = with_app(|a| a.capture.shot.as_ref().map(|s| s.png.clone())).flatten() {
                save(png);
            }
            close();
        }
        _ => close(),
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(render);
            LRESULT(0)
        }
        WM_NCHITTEST => draw::panel_hit(hwnd, lparam, M),
        WM_TIMER if wparam.0 == TIMER_GO => {
            // While the pointer is on it, it waits.
            let over = with_app(|a| {
                let c = &mut a.capture;
                if c.hover.is_some() || c.pressed.is_some() {
                    c.until = Some(Instant::now() + Duration::from_secs(3));
                }
                c.until.is_none_or(|t| Instant::now() >= t)
            })
            .unwrap_or(true);
            if over {
                close();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = util::lparam_point(lparam);
            let h = hit_at(x, y);
            with_app(|a| a.capture.pressed = h.map(|h| (h, cursor())));
            unsafe {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_point(lparam);
            let far = with_app(|a| a.capture.pressed.filter(|p| (cursor().0 - p.1.0).abs().max((cursor().1 - p.1.1).abs()) > a.capture.surf.px(6.0))).flatten();
            if far.is_some() {
                with_app(|a| a.capture.pressed = None);
                unsafe {
                    let _ = ReleaseCapture();
                }
                drag(hwnd);
                return LRESULT(0);
            }
            let h = hit_at(x, y);
            with_app(|a| {
                if a.capture.hover != h {
                    a.capture.hover = h;
                    gdi::invalidate(hwnd);
                }
            });
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut t);
            }
            LRESULT(0)
        }
        // WM_MOUSELEAVE
        0x02A3 => {
            with_app(|a| a.capture.hover = None);
            gdi::invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            let (x, y) = util::lparam_point(lparam);
            let was = with_app(|a| a.capture.pressed.take()).flatten().map(|p| p.0);
            if let Some(h) = was.filter(|h| Some(*h) == hit_at(x, y)) {
                act(h);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            close();
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// ------------------------------------------------------------------------------------------------------------------ drawing

/// The size (DIPs) a picture of these pixels is shown at in this room: its own, or as large as fits. Pure.
fn fitted(size: (u32, u32), scale: f32, room: (f32, f32)) -> (f32, f32) {
    let (w, h) = (size.0 as f32 / scale, size.1 as f32 / scale);
    let k = (room.0 / w).min(room.1 / h).min(1.0);
    (w * k, h * k)
}

fn edit() {
    let Some((png, size, scale)) = with_app(|a| a.capture.shot.as_ref().map(|s| (s.png.clone(), s.size, a.capture.edit_surf.scale))).flatten() else { return };
    let s = gdi::screen();
    let room = ((s.right - s.left) as f32 / scale * 0.8, (s.bottom - s.top) as f32 / scale * 0.8 - BAR);
    let (w, h) = fitted(size, scale, room);
    spawn("hull-screenshot-open", move || {
        let most = (w.max(h) * scale).ceil() as u32;
        let Some(shown) = image::decode(&png, most) else { return };
        ui_call(move || {
            let hwnd = with_app(|a| {
                a.capture.edit = Some(Edit { png, shown, at: R::new(0.0, 0.0, w, h), per: size.0 as f32 / w, strokes: Vec::new(), tool: 0, ink: 0, drawing: false });
                a.capture.edit_hwnd
            });
            close();
            let Some(hwnd) = hwnd else { return };
            super::close_popups_except(hwnd);
            with_app(render_edit);
            draw::show(hwnd, true, true);
            crate::sys::tasks::activate(hwnd);
        });
    });
}

pub fn close_edit() {
    with_app(|a| {
        let c = &mut a.capture;
        if c.edit.take().is_some() {
            gdi::hide(c.edit_hwnd);
            c.edit_surf.rest();
        }
    });
}

fn render_edit(a: &mut App) {
    let s = gdi::screen();
    let c = &mut a.capture;
    let Some(e) = c.edit.as_mut() else { return };
    let (pw, ph) = (e.at.w, e.at.h);
    // As wide as the picture, but never too narrow for the tools.
    let w = (pw + PAD * 2.0).max(530.0);
    let h = PAD + ph + BAR;
    e.at = R::new(M + (w - pw) / 2.0, M + PAD, pw, ph);
    let (at, per, tool, ink) = (e.at, e.per, e.tool, e.ink);
    let (shown, strokes) = (e.shown.clone(), e.strokes.clone());
    let hover = c.edit_hover;
    let mut hits = Vec::new();
    c.edit_surf.draw(w + M * 2.0, h + M * 2.0, |cv| {
        cv.panel(M, M, w, h, draw::round::PANEL);
        cv.image(&shown, at, round::ROW, 1.0);
        cv.push_clip(at);
        for st in &strokes {
            let col = draw::hex(st.colour, st.opacity());
            for line in st.lines() {
                let p: Vec<(f32, f32)> = line.iter().map(|p| (at.x + p.0 / per, at.y + p.1 / per)).collect();
                cv.polyline(&p, col, st.width / per);
            }
        }
        cv.pop_clip();
        let y = at.bottom() + 12.0;
        let mut x = M + PAD;
        for (i, (_, ic)) in TOOLS.iter().enumerate() {
            let b = R::new(x, y, TOOL, TOOL);
            tool_button(cv, b, ic, hover == Some(Hit::Tool(i)), tool == i);
            hits.push((b, Hit::Tool(i)));
            x += TOOL + 2.0;
        }
        x += 12.0;
        for (i, col) in INKS.iter().enumerate() {
            let b = R::new(x, y + 4.0, 26.0, 26.0);
            cv.knob(b.cx(), b.cy(), 8.0, draw::hex(*col, 1.0), None);
            // White and black would be lost on a panel of nearly the same colour.
            if i >= 4 {
                cv.knob(b.cx(), b.cy(), 8.0, theme::border(), Some(1.0));
            }
            if ink == i {
                cv.knob(b.cx(), b.cy(), 12.5, theme::accent(), Some(2.0));
            }
            hits.push((b, Hit::Ink(i)));
            x += 28.0;
        }
        let mut x = M + w - PAD + 6.0;
        for (h, ic) in [(Hit::Close, icon::CLOSE), (Hit::Save, icon::SAVE), (Hit::Copy, icon::CLIPBOARD), (Hit::Undo, icon::UNDO)] {
            x -= TOOL + 6.0;
            let b = R::new(x, y, TOOL, TOOL);
            button(cv, b, ic, hover == Some(h));
            hits.push((b, h));
        }
    });
    c.edit_hits = hits;
    let v = &c.edit_surf;
    let (x, y) = ((s.left + s.right - v.px(w + M * 2.0)) / 2, (s.top + s.bottom - v.px(h + M * 2.0)) / 2);
    c.edit_surf.present(x, y, 1.0);
}

/// Puts the strokes into the picture on a worker, then hands the file on.
fn finish(then: impl FnOnce(Arc<Vec<u8>>, Vec<u8>) + Send + 'static) {
    let Some((png, strokes)) = with_app(|a| a.capture.edit.as_ref().map(|e| (e.png.clone(), e.strokes.clone()))).flatten() else { return };
    close_edit();
    spawn("hull-screenshot-draw", move || {
        let Some(img) = image::decode(&png, 32_768) else { return };
        let img = if strokes.is_empty() { img } else { image::new(img.w, img.h, pen::draw(&img, &strokes)) };
        let dib = clip::dib_of(&img);
        let png = if strokes.is_empty() { png } else { Arc::new(clip::bmp_of(&dib).and_then(|b| image::to_png(&b)).unwrap_or_default()) };
        if png.is_empty() {
            return ui_call(|| island::hint(icon::WARN, "The picture could not be made"));
        }
        ui_call(move || then(png, dib));
    });
}

fn edit_act(h: Hit) {
    match h {
        Hit::Close => close_edit(),
        Hit::Copy => finish(|png, dib| {
            let h = with_app(|a| a.clip.hwnd).unwrap_or_default();
            if clip::write_picture(h, &png, &dib) {
                island::hint(icon::CLIPBOARD, "Copied with what you drew");
            }
        }),
        Hit::Save => finish(|png, _| save(png)),
        _ => {
            with_app(|a| {
                if let Some(e) = &mut a.capture.edit {
                    match h {
                        Hit::Tool(i) => e.tool = i,
                        Hit::Ink(i) => e.ink = i,
                        Hit::Undo => drop(e.strokes.pop()),
                        _ => {}
                    }
                }
                gdi::invalidate(a.capture.edit_hwnd);
            });
        }
    }
}

fn edit_hit(x: i32, y: i32) -> Option<Hit> {
    with_app(|a| {
        let (dx, dy) = a.capture.edit_surf.dip(x, y);
        a.capture.edit_hits.iter().find(|h| h.0.contains(dx, dy)).map(|h| h.1)
    })
    .flatten()
}

/// The button is down on the picture, or moves there: a stroke begins, or goes on. Returns whether there is one.
fn stroke(x: i32, y: i32, begin: bool) -> bool {
    with_app(|a| {
        let c = &mut a.capture;
        let (dx, dy) = c.edit_surf.dip(x, y);
        let Some(e) = &mut c.edit else { return false };
        if begin && !e.at.contains(dx, dy) || !begin && !e.drawing {
            return false;
        }
        let p = ((dx - e.at.x) * e.per, (dy - e.at.y) * e.per);
        if begin {
            let tool = TOOLS[e.tool].0;
            let wide = if tool == Tool::Marker { 16.0 } else { 3.5 };
            e.strokes.push(Stroke { tool, colour: INKS[e.ink], width: wide * e.per, points: vec![p] });
            e.drawing = true;
        } else if let Some(s) = e.strokes.last_mut() {
            // A line by hand has every place; the others only where they begin and end.
            if matches!(s.tool, Tool::Arrow | Tool::Box) {
                s.points.truncate(1);
            }
            s.points.push(p);
        }
        gdi::invalidate(c.edit_hwnd);
        true
    })
    .unwrap_or(false)
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ctrl = || unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(render_edit);
            LRESULT(0)
        }
        WM_NCHITTEST => draw::panel_hit(hwnd, lparam, M),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = util::lparam_point(lparam);
            if stroke(x, y, true) {
                unsafe {
                    SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_point(lparam);
            if !stroke(x, y, false) {
                let h = edit_hit(x, y);
                with_app(|a| {
                    if a.capture.edit_hover != h {
                        a.capture.edit_hover = h;
                        gdi::invalidate(hwnd);
                    }
                });
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            let drew = with_app(|a| a.capture.edit.as_mut().is_some_and(|e| std::mem::take(&mut e.drawing))).unwrap_or(false);
            let (x, y) = util::lparam_point(lparam);
            if let Some(h) = edit_hit(x, y).filter(|_| !drew) {
                edit_act(h);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            match wparam.0 {
                0x1B => close_edit(),
                0x0D => edit_act(Hit::Copy),
                0x43 if ctrl() => edit_act(Hit::Copy),
                0x53 if ctrl() => edit_act(Hit::Save),
                0x5A if ctrl() => edit_act(Hit::Undo),
                n @ 0x31..=0x34 => edit_act(Hit::Tool(n - 0x31)),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close_edit();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Screenshot mode: a made-up picture on the card, or with something drawn on it.
pub fn shot(editing: bool) {
    let (w, h) = (960u32, 540u32);
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let sun = (x as f32 - 700.0).hypot(y as f32 - 160.0) < 60.0;
            let hill = y as f32 > 380.0 - (x as f32 / 140.0).sin() * 50.0;
            if sun { [150, 220, 255, 255] } else if hill { [96, 120, 70, 255] } else { [(220 - y / 6) as u8, (150 - y / 8) as u8, (110 + y / 5) as u8, 255] }
        })
        .collect();
    let img = image::new(w, h, px);
    let s = Shot { png: Arc::new(Vec::new()), size: (w, h), small: img.clone() };
    if !editing {
        return show(s);
    }
    with_app(|a| {
        let line = |tool, colour, width, points: &[(f32, f32)]| Stroke { tool, colour, width, points: points.to_vec() };
        let strokes = vec![
            line(Tool::Marker, INKS[1], 26.0, &[(80.0, 470.0), (420.0, 470.0)]),
            line(Tool::Arrow, INKS[0], 6.0, &[(480.0, 330.0), (640.0, 210.0)]),
            line(Tool::Box, INKS[3], 6.0, &[(610.0, 80.0), (790.0, 250.0)]),
        ];
        a.capture.shot = Some(s);
        a.capture.edit = Some(Edit { png: Arc::new(Vec::new()), shown: img, at: R::new(0.0, 0.0, 720.0, 405.0), per: 960.0 / 720.0, strokes, tool: 2, ink: 0, drawing: false });
        render_edit(a);
    });
}

/// Screenshot mode: a file that arrived.
pub fn shot_file() {
    show_files(vec![File { path: r"C:\Downloads\Studio handbook for the whole year.pdf".into(), size: 4_404_019 }], None);
}

pub fn shot_window(editing: bool) -> HWND {
    with_app(|a| if editing { a.capture.edit_hwnd } else { a.capture.hwnd }).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_keeps_its_ending() {
        let w = |s: &str| s.chars().count() as f32;
        assert_eq!(shortened("a.pdf", 10.0, w), "a.pdf");
        assert_eq!(shortened("Annual report of the studio.pdf", 20.0, w), "Annual repor…dio.pdf");
        assert!(shortened("no ending at all, and it is long", 12.0, w).ends_with("long"));
        assert!(w(&shortened(&"ü".repeat(300), 20.0, w)) <= 20.0);
    }

    #[test]
    fn several_files_are_one_card() {
        let file = |n: &str, size| File { path: format!(r"C:\D\{n}"), size };
        let mut f = Files { all: vec![file("a.zip", 2048)], pic: None };
        assert_eq!(f.said(), ("a.zip".to_string(), "2.0 KB".to_string()));
        f.add(Files { all: vec![file("b.zip", 1024), file("a.zip", 1024)], pic: None });
        assert_eq!(f.said(), ("2 files".to_string(), "2.0 KB together".to_string()));
    }

    #[test]
    fn a_picture_fits_the_room_and_never_grows() {
        assert_eq!(fitted((400, 200), 1.0, (1500.0, 800.0)), (400.0, 200.0));
        assert_eq!(fitted((3000, 1000), 1.0, (1500.0, 800.0)), (1500.0, 500.0));
        assert_eq!(fitted((800, 1600), 2.0, (1500.0, 400.0)), (200.0, 400.0));
    }
}
