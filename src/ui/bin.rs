//! The Recycle Bin as an item of the bar or the dock: whether there is anything in it, a click that opens it, files dropped on it,
//! and emptying it. Nothing is read or waited for until it is added.

use std::cell::Cell;

use super::draw::icon;
use super::menu::{self, At, Entry, Mark};
use super::screens::Anchor;
use super::{config, extras, island, spawn, ui_call, with_app};
use crate::sys::bin::{self, Holds};

thread_local! {
    /// What was in it when it was last looked at.
    static HOLDS: Cell<Holds> = const { Cell::new(Holds { things: 0, bytes: 0 }) };
}

pub fn holds() -> Holds {
    HOLDS.get()
}

/// Its picture: a closed bin, or one with paper over its rim.
pub fn picture() -> &'static str {
    if holds().things == 0 { icon::BIN } else { icon::BIN_FULL }
}

fn placed() -> bool {
    config::get().zone_of("bin").is_some() && !super::film::on() && !super::shots::active()
}

pub const CHANGED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 15;

thread_local! {
    static LISTENER: Cell<u32> = const { Cell::new(0) };
    static READING: Cell<bool> = const { Cell::new(false) };
    static AGAIN: Cell<bool> = const { Cell::new(false) };
}

/// A large drop can send many changes during one count. Only the last count matters.
pub fn look() {
    if !placed() {
        return;
    }
    if READING.replace(true) {
        AGAIN.set(true);
        return;
    }
    spawn("hull-bin-look", || {
        let h = bin::holds();
        ui_call(move || {
            READING.set(false);
            if AGAIN.replace(false) {
                look();
            } else if let Some(h) = h && HOLDS.replace(h) != h {
                with_app(|a| extras::redraw(a, &["bin"]));
            }
        });
    });
}

pub fn stop() {
    bin::stop(LISTENER.take());
}

pub fn follow() {
    if !placed() {
        stop();
    } else if LISTENER.get() == 0 && let Some(hwnd) = with_app(|a| a.taskbar.hwnd) {
        LISTENER.set(bin::watch(hwnd, CHANGED));
        look();
    }
}

pub fn open() {
    super::opening::uri("shell:RecycleBinFolder");
}

/// On a thread of its own that Windows' questions and progress can have a window on; then it is looked at again.
fn work(name: &str, failed: &'static str, f: impl FnOnce() -> Result<(), String> + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(move || unsafe {
        let r = match windows::Win32::System::Ole::OleInitialize(None) {
            Ok(()) => {
                let result = f();
                windows::Win32::System::Ole::OleUninitialize();
                result
            }
            Err(e) => Err(e.message()),
        };
        ui_call(move || {
            look();
            // What lay on the shelf too may be gone from there.
            super::shelf::look();
            if let Err(e) = r {
                crate::log!("recycle bin: {failed}: {e}");
                island::hint(icon::WARN, format!("{failed}: {e}"));
            }
        });
    });
}

/// Files were let go of on it.
pub fn put(paths: Vec<String>) {
    crate::log!("recycle bin: {} dropped on it", paths.len());
    work("hull-bin-put", "Not deleted", move || bin::put(&paths));
}

/// Asks once more: nothing brings back what was in it.
pub fn ask_to_empty(at: Anchor) {
    let rows = vec![Entry::item(1, icon::TRASH, "Delete for good"), Entry::item(2, icon::CLOSE, "Keep everything")];
    menu::open(("Empty the Recycle Bin?".into(), holds().said(), Some(Mark::Icon(icon::BIN_FULL))), rows, At::Bar(at), |pick| {
        if pick == 1 {
            work("hull-bin-empty", "Not emptied", bin::empty);
        }
    }, || {});
}
