//! Keys on the screen for the controller: the letters, and a second page with signs and accents. What is typed goes to the
//! one window of Hull's they were opened for, as the letters a keyboard makes; Windows and other programs hear of nothing.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{M, Word, draw_words, tap, words_w};
use crate::sys::gamepad::Button;
use crate::ui::anim::{self, Presence};
use crate::ui::draw::{self, R, Surface, Text, icon, round, theme};
use crate::ui::focus::{self, Go};
use crate::ui::{App, gdi, with_app};

const ROWS: [[&str; 4]; 2] = [["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm,.-"], ["áéíóúñü¿¡€", "!@#$%^&*()", "_=+[]{}\\|~", ";:\"/?<>`´°"]];
/// Under them, with how many keys each is wide.
const FOOT: [(Key, f32); 4] = [(Key::Shift, 2.0), (Key::Signs, 2.0), (Key::Space, 4.0), (Key::Done, 2.0)];

const KEY: f32 = 44.0;
const HIGH: f32 = 34.0;
const GAP: f32 = 5.0;
const PAD: f32 = 12.0;
const WORDS: f32 = 30.0;
const W: f32 = PAD * 2.0 + KEY * 10.0 + GAP * 9.0;
const H: f32 = PAD * 2.0 + HIGH * 5.0 + GAP * 4.0 + WORDS;

const SAYS: [Word; 6] = [("A", "Type"), ("X", "Delete"), ("Y", "Space"), ("LT", "Shift"), (super::MENU, "Done"), ("B", "Close")];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Letter(char),
    Shift,
    Signs,
    Space,
    Done,
}

pub struct Keys {
    hwnd: HWND,
    surf: Surface,
    pres: Presence,
    /// The window they type into.
    to: HWND,
    on: Key,
    signs: bool,
    shift: bool,
}

impl Keys {
    pub fn create(hwnd: HWND) -> Keys {
        Keys { hwnd, surf: Surface::new(hwnd), pres: Presence::new(), to: HWND::default(), on: Key::Letter('g'), signs: false, shift: false }
    }
}

/// Every key of a page and where it is (DIPs, from the keys' own corner). Pure.
fn laid(signs: bool) -> Vec<(R, Key)> {
    let mut v = Vec::new();
    for (y, row) in ROWS[signs as usize].iter().enumerate() {
        for (x, c) in row.chars().enumerate() {
            v.push((R::new(PAD + x as f32 * (KEY + GAP), PAD + y as f32 * (HIGH + GAP), KEY, HIGH), Key::Letter(c)));
        }
    }
    let mut x = PAD;
    for (k, n) in FOOT {
        let w = KEY * n + GAP * (n - 1.0);
        v.push((R::new(x, PAD + 4.0 * (HIGH + GAP), w, HIGH), k));
        x += w + GAP;
    }
    v
}

/// From a key to the next that way, round to the other end of its row. Pure.
fn next(all: &[(R, Key)], on: Key, b: Button) -> Key {
    let go = match b {
        Button::Left => Go::Left,
        Button::Right => Go::Right,
        Button::Up => Go::Up,
        _ => Go::Down,
    };
    focus::step(all, Some(on), go).unwrap_or_else(|| {
        let Some(at) = all.iter().find(|k| k.1 == on).map(|k| k.0) else { return on };
        let row = || all.iter().filter(|k| k.0.y == at.y);
        match go {
            Go::Left => row().next_back().map_or(on, |k| k.1),
            Go::Right => row().next().map_or(on, |k| k.1),
            _ => on,
        }
    })
}

pub fn is_open() -> bool {
    with_app(|a| a.pad.keys.pres.open).unwrap_or(false)
}

/// They come up for a window of Hull's.
pub fn open(to: HWND) {
    let show = with_app(|a| {
        let k = &mut a.pad.keys;
        if k.pres.open && k.to == to {
            return None;
        }
        (k.to, k.signs, k.shift, k.on) = (to, false, false, Key::Letter('g'));
        k.pres.show(true);
        Some(k.hwnd)
    })
    .flatten();
    if let Some(h) = show {
        crate::ui::launcher::over_keyboard();
        with_app(render);
        draw::show(h, true, false);
    }
}

pub fn close() {
    with_app(|a| {
        let k = &mut a.pad.keys;
        if k.pres.open {
            k.pres.hide(true);
            gdi::invalidate(k.hwnd);
        }
    });
}

fn letter(to: HWND, c: char) {
    unsafe {
        SendMessageW(to, WM_CHAR, Some(WPARAM(c as usize)), Some(LPARAM(0)));
    }
}

pub fn press(b: Button, again: bool) {
    if again && !b.is_way() && b != Button::X {
        return;
    }
    let Some((to, on, list)) = with_app(|a| (a.pad.keys.to, a.pad.keys.on, a.launcher.hwnd == a.pad.keys.to || a.clip.hwnd == a.pad.keys.to)) else { return };
    match b {
        Button::B => close(),
        Button::X => letter(to, '\u{8}'),
        Button::Y => letter(to, ' '),
        Button::Lt => put(Key::Shift, to),
        Button::Rt => put(Key::Signs, to),
        Button::Menu => put(Key::Done, to),
        Button::A => put(on, to),
        // Through what was found, or through the text.
        Button::Lb => tap(to, if list { 0x26 } else { 0x25 }),
        Button::Rb => tap(to, if list { 0x28 } else { 0x27 }),
        Button::View => {}
        _ => _ = with_app(|a| a.pad.keys.on = next(&laid(a.pad.keys.signs), on, b)),
    }
    with_app(|a| gdi::invalidate(a.pad.keys.hwnd));
}

fn put(k: Key, to: HWND) {
    match k {
        Key::Letter(c) => {
            let shift = with_app(|a| std::mem::take(&mut a.pad.keys.shift)).unwrap_or(false);
            letter(to, if shift { upper(c) } else { c });
        }
        Key::Space => letter(to, ' '),
        Key::Shift => _ = with_app(|a| a.pad.keys.shift = !a.pad.keys.shift),
        Key::Signs => {
            with_app(|a| {
                let k = &mut a.pad.keys;
                // On the same place of the other page.
                let i = laid(k.signs).iter().position(|x| x.1 == k.on);
                k.signs = !k.signs;
                k.on = i.and_then(|i| laid(k.signs).get(i).map(|x| x.1)).unwrap_or(Key::Signs);
            });
        }
        Key::Done => {
            close();
            tap(to, 0x0D);
        }
    }
}

fn upper(c: char) -> char {
    c.to_uppercase().next().unwrap_or(c)
}

pub fn render(a: &mut App) {
    let k = &mut a.pad.keys;
    if k.pres.gone() {
        if k.surf.w > 0 {
            gdi::hide(k.hwnd);
            k.surf.rest();
        }
        return;
    }
    let t = k.pres.t.value();
    let (on, signs, shift) = (k.on, k.signs, k.shift);
    k.surf.draw(W + M * 2.0, H + M * 2.0, |c| {
        c.panel(M, M, W, H, round::PANEL);
        for (r, key) in laid(signs) {
            let r = R::new(r.x + M, r.y + M, r.w, r.h);
            let (here, set) = (key == on, key == Key::Shift && shift || key == Key::Signs && signs);
            let col = if here { theme::on_accent() } else { theme::text() };
            c.rrect(r.x, r.y, r.w, r.h, round::ROW, if here { theme::accent() } else if set { theme::fill_sel() } else { theme::fill() });
            if set && here {
                c.rrect_line(r.x + 2.0, r.y + 2.0, r.w - 4.0, r.h - 4.0, round::CHIP, col.alpha(0.6), 1.5);
            }
            let word = Text::new(12.5, col).w(600).center();
            let mut say = |s: &str, t: &Text| c.text(s, r.x, r.y, r.w, r.h, t);
            match key {
                Key::Letter(l) => say(&if shift { upper(l) } else { l }.to_string(), &Text::new(16.0, col).w(500).center()),
                Key::Shift => say("Shift", &word),
                Key::Signs => say(if signs { "abc" } else { "#+= ñ" }, &word),
                Key::Space => say("Space", &word),
                Key::Done => c.icon(icon::CHECK, r.cx(), r.cy(), 17.0, col, 2.0),
            }
        }
        draw_words(c, &SAYS, M + (W - words_w(&SAYS)) / 2.0, M + H - WORDS / 2.0 - 3.0);
    });
    let s = gdi::monitor_of(k.to);
    let (w, h) = (k.surf.px(W), k.surf.px(H));
    // It comes up from below.
    let y = s.bottom - h - k.surf.px(10.0) + k.surf.px((1.0 - t) * 24.0);
    k.surf.present((s.left + s.right - w) / 2 - k.surf.px(M), y - k.surf.px(M), t);
    if k.pres.moving() {
        anim::frame(k.hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_is_full_and_no_key_is_twice() {
        for signs in [false, true] {
            let all = laid(signs);
            assert_eq!(all.len(), 44);
            for (i, k) in all.iter().enumerate() {
                assert!(all[i + 1..].iter().all(|o| o.1 != k.1), "{:?}", k.1);
                assert!(k.0.right() <= W - PAD + 0.1 && k.0.bottom() <= H - WORDS - PAD + 0.1, "{:?}", k.1);
            }
            let end = all.iter().filter(|k| k.0.y > 150.0).map(|k| k.0.right()).fold(0.0, f32::max);
            assert!((end - (W - PAD)).abs() < 0.1, "the last row is as wide as the others");
        }
    }

    #[test]
    fn the_ways_go_from_key_to_key() {
        let all = laid(false);
        let go = |from: char, b| next(&all, Key::Letter(from), b);
        assert_eq!(go('g', Button::Right), Key::Letter('h'));
        assert_eq!(go('g', Button::Up), Key::Letter('t'));
        assert_eq!(go('p', Button::Right), Key::Letter('q'), "round");
        assert_eq!(go('q', Button::Left), Key::Letter('p'));
        assert_eq!(go('5', Button::Up), Key::Letter('5'), "the end");
        assert_eq!(go('v', Button::Down), Key::Signs);
        assert_eq!(next(&all, Key::Space, Button::Right), Key::Done);
        assert_eq!(next(&all, Key::Done, Button::Right), Key::Shift);
        assert_eq!((upper('ñ'), upper('1'), upper('a')), ('Ñ', '1', 'A'));
    }
}
