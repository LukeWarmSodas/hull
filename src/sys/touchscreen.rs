//! Swipes in from an edge of a touch screen, wherever they are made: over another program's window, over a game.
//!
//! A window only hears of the fingers that land on it, and Windows keeps the first of a swipe from the edge to itself (Start,
//! the widgets, the notifications). So the screen is read as the trackpad is (see `touchpad`): raw input, HID usage page 0x0D,
//! usage 0x04, which every window may ask for in the background. It is told where the fingers are, beside what Windows and
//! the program under them do with the same fingers. Nothing is kept from anybody, and nothing is done to another program: no
//! hook, no input sent. A touch says where it landed and, once, whether it came in from an edge; the rest is forgotten.

use std::collections::HashMap;

use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::UI::Controls::{POINTER_DEVICE_INFO, POINTER_DEVICE_TYPE_TOUCH};
use windows::Win32::UI::Input::Pointer::GetPointerDevices;
use windows::Win32::UI::Input::*;

use super::touchpad::{self, Pad};

/// A touch screen's usage on the digitizer page.
pub const USAGE: u16 = 0x04;

/// An edge of the screen a finger came in from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// What the fingers did, in the screen's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Heard {
    /// The first finger landed here.
    Landed(i32, i32),
    /// It came in from this edge: once a touch.
    Swiped(Side),
}

/// This near an edge (a part of the shorter side: about 3 mm of a 7-inch screen) a touch can be a swipe from it.
const NEAR: f32 = 0.035;
/// This far in, it is one.
const IN: f32 = 0.04;

/// The first finger of a touch. Pure: fed with where the fingers are, by their numbers, as parts of the screen.
#[derive(Default, Debug)]
pub struct Track {
    finger: Option<Finger>,
}

#[derive(Clone, Copy, Debug)]
struct Finger {
    id: u32,
    from: (f32, f32),
    told: bool,
    seen: u64,
}

impl Track {
    /// One report: the fingers in it (number, whether it touches, where in pixels), on a screen `size` large, at `ms`.
    pub fn feed(&mut self, fingers: &[(u32, bool, (f32, f32))], size: (f32, f32), ms: u64) -> Option<Heard> {
        // One that was never seen to lift (another desktop had the screen) is not waited for.
        if self.finger.is_some_and(|f| ms.saturating_sub(f.seen) > 1000) {
            self.finger = None;
        }
        let Some(f) = self.finger.as_mut() else {
            let &(id, _, from) = fingers.iter().find(|f| f.1)?;
            self.finger = Some(Finger { id, from, told: false, seen: ms });
            return Some(Heard::Landed(from.0 as i32, from.1 as i32));
        };
        let &(_, down, at) = fingers.iter().find(|x| x.0 == f.id)?;
        f.seen = ms;
        // A flick can be in and up again between two reports.
        let side = if f.told { None } else { side(f.from, at, size) };
        f.told |= side.is_some();
        if !down {
            self.finger = None;
        }
        side.map(Heard::Swiped)
    }
}

/// The edge a finger that went from `a` to `b` came in from. Pure.
fn side(a: (f32, f32), b: (f32, f32), (w, h): (f32, f32)) -> Option<Side> {
    let (near, enough) = (w.min(h) * NEAR, w.min(h) * IN);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let from = [(Side::Bottom, h - a.1, -dy, dx), (Side::Top, a.1, dy, dx), (Side::Left, a.0, dx, dy), (Side::Right, w - a.0, -dx, dy)];
    from.into_iter().find(|(_, off, inward, along)| *off <= near && *inward >= enough && *inward > along.abs()).map(|f| f.0)
}

/// A place on the panel (parts of its width and height, as it was built) on a screen turned by `turn` quarters, as Windows
/// counts them. Pure.
fn turned((x, y): (f32, f32), turn: u32) -> (f32, f32) {
    match turn {
        1 => (1.0 - y, x),
        2 => (1.0 - x, 1.0 - y),
        3 => (y, 1.0 - x),
        _ => (x, y),
    }
}

/// Which screen a touch screen is, and how it is turned: Windows' own idea of it.
fn screen_of(dev: HANDLE) -> Option<(RECT, u32)> {
    unsafe {
        let mut n = 0u32;
        let _ = GetPointerDevices(&mut n, None);
        let mut v = vec![POINTER_DEVICE_INFO::default(); n as usize];
        if n == 0 || GetPointerDevices(&mut n, Some(v.as_mut_ptr())).is_err() {
            return None;
        }
        let touch = |d: &&POINTER_DEVICE_INFO| d.pointerDeviceType == POINTER_DEVICE_TYPE_TOUCH;
        let d = v.iter().filter(touch).find(|d| d.device == dev).or_else(|| v.iter().find(touch))?;
        rect_of(d.monitor).map(|r| (r, d.displayOrientation))
    }
}

fn rect_of(m: HMONITOR) -> Option<RECT> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool().then_some(mi.rcMonitor)
}

/// Whether a finger (or a pen) was used last, not the mouse: Windows then draws no pointer, and says why. Known also when the
/// fingers themselves are not heard.
pub fn used_last() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{CURSOR_SUPPRESSED, CURSORINFO, GetCursorInfo};
    let mut c = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
    unsafe { GetCursorInfo(&mut c) }.is_ok() && c.flags.0 & CURSOR_SUPPRESSED.0 != 0
}

/// Starts (or stops) hearing the touch screens, on `hwnd` as WM_INPUT.
pub fn listen(hwnd: HWND, on: bool) -> bool {
    let d = RAWINPUTDEVICE { usUsagePage: 0x0D, usUsage: USAGE, dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE }, hwndTarget: if on { hwnd } else { HWND::default() } };
    let ok = unsafe { RegisterRawInputDevices(&[d], std::mem::size_of::<RAWINPUTDEVICE>() as u32) }.is_ok();
    crate::log!("touch screen: {} ({})", if on { "listening" } else { "not listening" }, if ok { "ok" } else { "refused" });
    ok
}

#[derive(Default)]
pub struct Touchscreen {
    /// `None`: not a touch screen.
    known: HashMap<isize, Option<Pad>>,
    /// The screen the touch in progress is on.
    on: Option<(RECT, u32)>,
    track: Track,
    buf: Vec<u64>,
}

impl Touchscreen {
    /// WM_INPUT: what the fingers did, and on which screen. `None`: it came from something else.
    pub fn input(&mut self, l: LPARAM) -> Option<Vec<(Heard, RECT)>> {
        let h = HRAWINPUT(l.0 as *mut _);
        let head = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let (dev, data, size, count) = unsafe {
            let mut n = 0u32;
            GetRawInputData(h, RID_INPUT, None, &mut n, head);
            if n == 0 || n > 65_536 {
                return None;
            }
            self.buf.resize(n as usize / 8 + 1, 0);
            if GetRawInputData(h, RID_INPUT, Some(self.buf.as_mut_ptr() as *mut _), &mut n, head) != n {
                return None;
            }
            let ri = &*(self.buf.as_ptr() as *const RAWINPUT);
            if ri.header.dwType != RIM_TYPEHID.0 {
                return None;
            }
            let hid = &ri.data.hid;
            (ri.header.hDevice, hid.bRawData.as_ptr(), hid.dwSizeHid as usize, hid.dwCount as usize)
        };
        let pad = self.known.entry(dev.0 as isize).or_insert_with(|| (touchpad::usage(dev) == Some(USAGE)).then(|| touchpad::describe(dev, 1)).flatten()).as_ref()?;
        let prep = PHIDP_PREPARSED_DATA(pad.prep.as_ptr() as isize);
        let ms = (crate::util::uptime() * 1000.0) as u64;
        let mut out = Vec::new();
        for i in 0..count {
            // The report, copied: one HID call takes it as writable.
            let mut rep = unsafe { std::slice::from_raw_parts(data.add(i * size), size) }.to_vec();
            let value = |page: u16, of: u16, usage: u16, rep: &[u8]| {
                let mut v = 0u32;
                (unsafe { HidP_GetUsageValue(HidP_Input, page, Some(of), usage, &mut v, prep, rep) } == HIDP_STATUS_SUCCESS).then_some(v)
            };
            // How many of its places are filled (0: the rest of the report before it).
            let filled = value(0x0D, 0, 0x54, &rep).filter(|n| *n > 0).map_or(usize::MAX, |n| n as usize);
            let mut found = Vec::new();
            for &f in pad.fingers.iter().take(filled) {
                // Usage 0x42 on the digitizer page: the finger touches. 0x51: its number.
                let (mut us, mut n) = ([0u16; 8], 8u32);
                let ok = unsafe { HidP_GetUsages(HidP_Input, 0x0D, Some(f), us.as_mut_ptr(), &mut n, prep, &mut rep) } == HIDP_STATUS_SUCCESS;
                let (Some(x), Some(y)) = (value(0x01, f, 0x30, &rep), value(0x01, f, 0x31, &rep)) else { continue };
                let id = value(0x0D, f, 0x51, &rep).unwrap_or(0);
                found.push((id, ok && us[..n as usize].contains(&0x42), (x as f32 / pad.width, y as f32 / pad.height)));
            }
            if self.track.finger.is_none() && found.iter().any(|f| f.1) {
                self.on = screen_of(dev);
            }
            let Some((r, turn)) = self.on else { continue };
            let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
            for f in &mut found {
                let (x, y) = turned(f.2, turn);
                f.2 = (x * w, y * h);
            }
            match self.track.feed(&found, (w, h), ms) {
                Some(Heard::Landed(x, y)) => out.push((Heard::Landed(r.left + x, r.top + y), r)),
                Some(s) => out.push((s, r)),
                None => {}
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: (f32, f32) = (1920.0, 1080.0);

    /// One finger along these places, 8 ms apart, and up.
    fn swipe(at: &[(f32, f32)]) -> Vec<Heard> {
        let mut t = Track::default();
        let mut out: Vec<Heard> = at.iter().enumerate().filter_map(|(i, p)| t.feed(&[(7, true, *p)], S, i as u64 * 8)).collect();
        out.extend(t.feed(&[(7, false, *at.last().unwrap())], S, at.len() as u64 * 8));
        assert!(t.finger.is_none(), "it lifted");
        out
    }

    #[test]
    fn a_swipe_up_from_the_bottom_is_told_once() {
        let up: Vec<(f32, f32)> = (0..20).map(|i| (900.0, 1078.0 - i as f32 * 12.0)).collect();
        assert_eq!(swipe(&up), [Heard::Landed(900, 1078), Heard::Swiped(Side::Bottom)]);
        // A flick, over between two reports.
        assert_eq!(swipe(&[(900.0, 1070.0), (910.0, 900.0)]), [Heard::Landed(900, 1070), Heard::Swiped(Side::Bottom)]);
    }

    #[test]
    fn what_is_no_swipe_from_an_edge() {
        let landed = |x: i32, y: i32| vec![Heard::Landed(x, y)];
        assert_eq!(swipe(&[(900.0, 1078.0), (902.0, 1070.0)]), landed(900, 1078), "a tap at the edge");
        assert_eq!(swipe(&[(900.0, 1078.0), (1200.0, 1020.0)]), landed(900, 1078), "along it");
        assert_eq!(swipe(&[(900.0, 1000.0), (900.0, 600.0)]), landed(900, 1000), "up from the middle: scrolling");
        assert_eq!(swipe(&[(900.0, 1000.0), (900.0, 1078.0)]), landed(900, 1000), "out over the edge");
    }

    #[test]
    fn each_edge_is_itself() {
        for (a, b, s) in [((2.0, 500.0), (200.0, 510.0), Side::Left), ((1918.0, 500.0), (1700.0, 510.0), Side::Right), ((900.0, 1.0), (900.0, 200.0), Side::Top)] {
            assert_eq!(side(a, b, S), Some(s));
        }
    }

    #[test]
    fn only_the_first_finger_counts() {
        let mut t = Track::default();
        assert!(t.feed(&[(1, true, (500.0, 500.0))], S, 0).is_some());
        assert_eq!(t.feed(&[(1, true, (500.0, 500.0)), (2, true, (900.0, 1079.0))], S, 8), None);
        assert_eq!(t.feed(&[(2, true, (900.0, 700.0))], S, 16), None);
        // Never seen to lift, it is not waited for.
        assert_eq!(t.feed(&[(3, true, (900.0, 1079.0))], S, 1100), Some(Heard::Landed(900, 1079)));
    }

    #[test]
    fn a_turned_screen_has_its_edges_where_they_are_seen() {
        // The panel's own left side is the top of the picture after one quarter.
        assert_eq!(turned((0.0, 0.5), 1).1, 0.0);
        assert_eq!(turned((1.0, 0.5), 3).1, 0.0);
        assert_eq!(turned((0.25, 1.0), 2), (0.75, 0.0));
        assert_eq!(turned((0.25, 1.0), 0), (0.25, 1.0));
    }
}
