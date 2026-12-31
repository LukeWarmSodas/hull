//! What is being dragged from one Hull window to another (a tray icon to the tray's overflow, a control out of the
//! control centre onto the bar): a small tile under the pointer, in a window of its own that clicks go through.
//!
//! As long as anything is dragged, it also looks whether it still is. A program that opens and comes to the front takes the
//! pointer from Hull without a word: the button's release goes there, and what was dragged would hang where it was.

use std::cell::Cell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::draw::{self, Surface, Text, theme};
use super::{App, gdi, with_app};
use crate::sys::picture::Picture;

const TILE: f32 = 40.0;
const M: f32 = 18.0;

#[derive(Clone)]
pub enum Look {
    /// A program's tray icon.
    Icon(Picture),
    /// One of Hull's icons, with a label beside it.
    Glyph(&'static str, String),
}

pub struct Ghost {
    pub hwnd: HWND,
    surf: Surface,
    look: Option<Look>,
    /// Over somewhere it can be dropped: drawn lifted, with the accent.
    ok: bool,
    at: (i32, i32),
}

const TIMER_HELD: usize = 1;
/// How often it is looked at (ms), and how many looks without a button mean that its release went unheard.
const LOOK: u32 = 50;
const LOOKS: u32 = 6;

thread_local! {
    /// The window in front when the drag began, and for how many looks no button has been down.
    static HELD: Cell<(isize, u32)> = const { Cell::new((0, 0)) };
}

/// A drag began: it is watched until `unwatch`, and let go of when it is lost (`itemdrag::let_go`).
pub fn watch() {
    if super::shots::active() || super::film::on() {
        return;
    }
    HELD.with(|h| h.set((unsafe { GetForegroundWindow() }.0 as isize, 0)));
    if let Some(h) = with_app(|a| a.ghost.hwnd) {
        unsafe {
            let _ = SetTimer(Some(h), TIMER_HELD, LOOK, None);
        }
    }
}

pub fn unwatch() {
    if let Some(h) = with_app(|a| a.ghost.hwnd) {
        unsafe {
            let _ = KillTimer(Some(h), TIMER_HELD);
        }
    }
}

/// Whether what is dragged is lost: another program came to the front, or no button has been down for a few looks (another
/// desktop had the pointer: the lock screen, a password prompt). A few, as a release on its way is no lost one.
fn lost() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetCapture, VK_LBUTTON, VK_RBUTTON};
    let (began, looks) = HELD.with(|h| h.get());
    let front = unsafe { GetForegroundWindow() };
    if !front.is_invalid() && front.0 as isize != began && crate::util::window_pid(front) != std::process::id() {
        return true;
    }
    // A finger or a pen may count as no button, but the window it is on has the pointer as long as it is down.
    let held = super::touch::down() || !unsafe { GetCapture() }.is_invalid() || [VK_LBUTTON, VK_RBUTTON].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0);
    let looks = if held { 0 } else { looks + 1 };
    HELD.with(|h| h.set((began, looks)));
    looks >= LOOKS
}

impl Ghost {
    pub fn create() -> Ghost {
        let class = gdi::register_class("HullGhost", Some(proc_));
        let hwnd = draw::layered_popup(class, WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT);
        Ghost { hwnd, surf: Surface::new(hwnd), look: None, ok: false, at: (0, 0) }
    }
}

/// Starts showing `look` under the pointer at (x, y) (screen pixels).
pub fn show(look: Look, x: i32, y: i32) {
    with_app(|a| {
        a.ghost.look = Some(look);
        a.ghost.ok = false;
        a.ghost.at = (x, y);
        render(a);
    });
    if let Some(h) = with_app(|a| a.ghost.hwnd) {
        draw::show(h, true, false);
    }
    watch();
}

/// The pointer moved; `ok`: what is under it would take the drop.
pub fn move_to(x: i32, y: i32, ok: bool) {
    with_app(|a| {
        if a.ghost.look.is_none() {
            return;
        }
        let redraw = a.ghost.ok != ok;
        a.ghost.at = (x, y);
        a.ghost.ok = ok;
        if redraw {
            render(a);
        } else {
            let (w, _) = size(&a.ghost);
            let s = a.ghost.surf.scale;
            a.ghost.surf.present(x - (w / 2.0 * s) as i32, y - ((M + TILE / 2.0) * s) as i32, 0.92);
        }
    });
}

pub fn hide() {
    unwatch();
    with_app(|a| {
        a.ghost.look = None;
        gdi::hide(a.ghost.hwnd);
        a.ghost.surf.rest();
    });
}

fn size(g: &Ghost) -> (f32, f32) {
    match &g.look {
        Some(Look::Glyph(_, label)) => (M * 2.0 + TILE + draw::measure(label, &label_t()) + 18.0, M * 2.0 + TILE),
        _ => (M * 2.0 + TILE, M * 2.0 + TILE),
    }
}

fn label_t() -> Text {
    Text::new(12.5, theme::text()).w(600)
}

fn render(a: &mut App) {
    let g = &mut a.ghost;
    let Some(look) = g.look.clone() else { return };
    let (w, h) = size(g);
    let ok = g.ok;
    g.surf.draw(w, h, |c| {
        let s = if ok { 1.06 } else { 1.0 };
        c.with_transform(s, w / 2.0, h / 2.0, 0.0, 0.0, |c| {
            c.panel(M, M, w - M * 2.0, TILE, 12.0);
            if ok {
                c.rrect(M, M, w - M * 2.0, TILE, 12.0, theme::tint());
            }
            match &look {
                Look::Icon(hi) => c.picture(hi, M + TILE / 2.0 - 10.0, M + TILE / 2.0 - 10.0, 20.0, 1.0),
                Look::Glyph(ic, label) => {
                    c.icon(ic, M + TILE / 2.0, M + TILE / 2.0, 17.0, if ok { theme::accent() } else { theme::text_2() }, 1.8);
                    c.text(label, M + TILE - 2.0, M, w - M * 2.0 - TILE, TILE, &label_t());
                }
            }
        });
    });
    let s = g.surf.scale;
    g.surf.present(g.at.0 - (w / 2.0 * s) as i32, g.at.1 - ((M + TILE / 2.0) * s) as i32, 0.92);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(render);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_HELD => {
            if lost() {
                crate::log!("drag: let go of, another window has the pointer");
                super::itemdrag::let_go();
            }
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(-1), // HTTRANSPARENT
        WM_MOUSEACTIVATE | WM_POINTERACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
