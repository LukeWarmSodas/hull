//! A line of text being changed where it stands: a thing to do, an appointment. Typed characters go in at the caret; the
//! arrows, Home and End (with Ctrl by the word), Backspace and Delete, Ctrl+A, Ctrl+C, Ctrl+X and Ctrl+V do what they do everywhere.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;

use super::draw::{self, R, Text, theme};

/// The longest it gets (letters).
const MOST: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub text: String,
    /// Where the caret is, in bytes.
    at: usize,
    /// All of it is chosen: what is typed takes its place.
    all: bool,
}

impl Line {
    pub fn new(text: &str) -> Line {
        Line { text: text.to_string(), at: text.len(), all: false }
    }

    fn put(&mut self, s: &str) {
        if std::mem::take(&mut self.all) {
            (self.text, self.at) = (String::new(), 0);
        }
        let room = MOST.saturating_sub(self.text.chars().count());
        let s: String = s.chars().filter(|c| !c.is_control()).take(room).collect();
        self.text.insert_str(self.at, &s);
        self.at += s.len();
    }

    /// The letter before the caret and the one after it, or the word.
    fn before(&self, word: bool) -> usize {
        let t = &self.text[..self.at];
        if word { t.trim_end().rfind(char::is_whitespace).map_or(0, |i| i + t[i..].chars().next().map_or(1, char::len_utf8)) } else { t.char_indices().next_back().map_or(0, |c| c.0) }
    }
    fn after(&self, word: bool) -> usize {
        let t = &self.text[self.at..];
        let n = if word {
            let end = t.find(char::is_whitespace).unwrap_or(t.len());
            t.len() - t[end..].trim_start().len()
        } else {
            t.chars().next().map_or(0, char::len_utf8)
        };
        self.at + n
    }

    fn cut(&mut self, from: usize, to: usize) {
        if std::mem::take(&mut self.all) {
            (self.text, self.at) = (String::new(), 0);
        } else {
            self.text.replace_range(from..to, "");
            self.at = from;
        }
    }

    /// A `WM_CHAR`. The control characters are keys, which `key` has seen, but for the two that delete.
    pub fn typed(&mut self, code: u32) {
        match code {
            0x08 => self.cut(self.before(false), self.at),
            0x7F => self.cut(self.before(true), self.at),
            c => {
                if let Some(c) = char::from_u32(c).filter(|c| !c.is_control()) {
                    self.put(c.encode_utf8(&mut [0; 4]));
                }
            }
        }
    }

    /// A key that is not a letter. `take` and `give`: the clipboard.
    fn press(&mut self, vk: u32, ctrl: bool, take: impl Fn() -> String, give: impl Fn(&str) -> bool) {
        match vk {
            0x25 => self.at = if self.all { 0 } else { self.before(ctrl) },
            0x27 => self.at = if self.all { self.text.len() } else { self.after(ctrl) },
            0x24 => self.at = 0,
            0x23 => self.at = self.text.len(),
            0x2E => return self.cut(self.at, self.after(ctrl)),
            0x41 if ctrl => return self.all = !self.text.is_empty(),
            0x43 | 0x58 if ctrl && self.all => {
                if give(&self.text) && vk == 0x58 {
                    *self = Line::default();
                }
                return;
            }
            0x56 if ctrl => return self.put(take().lines().next().unwrap_or("")),
            _ => return,
        }
        self.all = false;
    }

    /// A `WM_KEYDOWN` of `owner`'s. Not from inside `with_app`: the clipboard may tell another of Hull's windows something.
    pub fn key(&mut self, owner: HWND, vk: u32) {
        let ctrl = unsafe { GetKeyState(0x11) } < 0;
        self.press(vk, ctrl, || crate::sys::apps::clipboard_text().unwrap_or_default(), |t| crate::sys::clip::write(owner, t));
    }

    /// How far it is moved to the left in `w`, to keep the caret in sight.
    fn shift(&self, w: f32, t: &Text) -> f32 {
        (draw::measure(&self.text[..self.at], t) + 3.0 - w).max(0.0)
    }

    /// The caret goes where it was clicked, `x` from the line's beginning.
    pub fn click(&mut self, x: f32, w: f32, t: &Text) {
        let x = x + self.shift(w, t);
        let ends = self.text.char_indices().map(|c| c.0).chain([self.text.len()]);
        let near = |i: &usize| (draw::measure(&self.text[..*i], t) - x).abs();
        self.at = ends.min_by(|a, b| near(a).total_cmp(&near(b))).unwrap_or(0);
        self.all = false;
    }

    /// Draws it with its caret; `r` is only the words' place.
    pub fn draw(&self, c: &mut draw::Canvas, r: R, t: &Text) {
        let (from, whole) = (r.x - self.shift(r.w, t), draw::measure(&self.text, t));
        c.push_clip(r);
        if self.all {
            c.rrect(from, r.cy() - 9.0, whole, 18.0, 3.0, theme::accent().alpha(0.35));
        }
        c.text(&self.text, from, r.y, whole + 4.0, r.h, t);
        if !self.all {
            c.rrect(from + draw::measure(&self.text[..self.at], t), r.cy() - 8.0, 1.5, 16.0, 0.75, theme::accent());
        }
        c.pop_clip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_changed_at_its_caret() {
        let mut l = Line::new("call Ána now");
        let key = |l: &mut Line, vk, ctrl| l.press(vk, ctrl, || "one\ntwo".into(), |_| true);
        key(&mut l, 0x25, true);
        assert_eq!(&l.text[l.at..], "now");
        l.typed(0x08);
        l.typed(0x08);
        l.typed('é' as u32);
        assert_eq!(l.text, "call Ánénow");
        key(&mut l, 0x24, false);
        key(&mut l, 0x2E, true);
        assert_eq!((l.text.as_str(), l.at), ("Ánénow", 0));
        key(&mut l, 0x56, true);
        assert_eq!(l.text, "oneÁnénow", "the first line of what was copied");
        l.typed(0x0D);
        key(&mut l, 0x41, true);
        l.typed('x' as u32);
        assert_eq!((l.text.as_str(), l.at), ("x", 1));
        l.typed(0x7F);
        key(&mut l, 0x25, false);
        l.typed(0x08);
        key(&mut l, 0x2E, false);
        assert_eq!(l, Line::default());
    }
}
