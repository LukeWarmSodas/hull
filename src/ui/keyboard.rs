//! Short messages after a lock key or a language shortcut. Nothing to do on a change of focus or on a tick.

use std::cell::Cell;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, KillTimer, SetTimer};

use super::{config, draw::icon, island, with_app};
use crate::sys::{extra, keys};

pub const TIMER: usize = 48;

pub fn configure(on: bool, shell: bool) {
    keys::hints(on);
    // With every other keyboard feature off, listen only for messages. Leave every shortcut to Windows.
    let Some(hwnd) = with_app(|a| {
        let o = &a.opts;
        (o.use_config && o.quit_after.is_none() && !o.keys_dry_run && !o.win_keys && !o.alt_tab && !(o.osd && (o.hide_taskbar || shell))).then_some(a.taskbar.hwnd)
    }).flatten() else { return };
    keys::set_chords(&[]);
    if on && !keys::running() {
        if let Err(e) = keys::install(hwnd, super::WM_HULL_KEY, keys::Config::default(), false) {
            crate::log!("keyboard messages unavailable: {e}");
        }
    } else if !on && keys::running() {
        keys::uninstall();
    }
}

thread_local! {
    static WAITING: Cell<Option<(usize, isize, u8)>> = const { Cell::new(None) };
}

/// The hook sees the release just before Windows does. Give the window a moment to make the change.
pub fn after(hwnd: HWND, key_or_window: usize, layout: isize) {
    WAITING.set(Some((key_or_window, layout, 0)));
    unsafe { SetTimer(Some(hwnd), TIMER, 70, None); }
}

fn lock(key: usize, state: i16) -> Option<String> {
    let name = match key {
        0x14 => "Caps Lock",
        0x90 => "Num Lock",
        _ => return None,
    };
    Some(format!("{name} {}", if state & 1 != 0 { "on" } else { "off" }))
}

fn changed(window: usize, front: usize, before: isize, now: &extra::Layout) -> Option<String> {
    if window == 0 || window != front || before == now.hkl || now.hkl == 0 {
        return None;
    }
    let word = if (before as u16 == now.hkl as u16 || now.language.is_empty()) && !now.layout.is_empty() { &now.layout } else { &now.language };
    (!word.is_empty()).then(|| word.clone())
}

pub fn check(hwnd: HWND) {
    let Some((key, before, attempt)) = WAITING.take() else { return };
    unsafe { let _ = KillTimer(Some(hwnd), TIMER); }
    if !config::get().keyboard_hints || super::fullscreen() {
        return;
    }
    let say = if before == 0 {
        lock(key, unsafe { GetKeyState(key as i32) })
    } else {
        let front = unsafe { GetForegroundWindow() };
        if front.0 as usize != key {
            return;
        }
        let word = changed(key, front.0 as usize, before, &extra::layout_of(front));
        if word.is_none() && attempt < 3 {
            WAITING.set(Some((key, before, attempt + 1)));
            unsafe { SetTimer(Some(hwnd), TIMER, 90, None); }
        }
        word
    };
    if let Some(word) = say {
        island::hint(icon::KEYBOARD, word);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_say_the_toggle_bit_even_if_an_app_set_it() {
        assert_eq!(lock(0x14, 1).as_deref(), Some("Caps Lock on"));
        assert_eq!(lock(0x90, i16::MIN).as_deref(), Some("Num Lock off"));
        assert!(lock(0x20, 1).is_none());
    }

    #[test]
    fn only_a_change_in_the_same_window_speaks() {
        let l = extra::Layout { hkl: 0x407, language: "Deutsch".into(), layout: "QWERTZ".into(), short: "DE".into() };
        assert_eq!(changed(1, 1, 0x409, &l).as_deref(), Some("Deutsch"));
        assert_eq!(changed(1, 1, 0x10407, &l).as_deref(), Some("QWERTZ"));
        assert_eq!(changed(1, 2, 0x409, &l), None);
        assert_eq!(changed(1, 1, 0x407, &l), None);
    }
}
