//! A game controller, read as games read it: XInput, which every Xbox controller and the controls of the handhelds speak.
//!
//! Hull asks where the buttons are and does nothing else with it: no hook, nothing in another program, no input sent. While
//! any other program is in front only one thing is looked for, the two buttons that call Hull, held for a moment; what else
//! is pressed is the game's, and is not even kept. Only when one of Hull's own windows is in front do the other buttons
//! count (`ui::pad` says what for). One that was down before that has to be let go of first, so nothing pressed in a game
//! presses something in Hull.
//!
//! XInput tells nothing by itself, so it is asked: eight times a second, sixty while Hull is being used with it. Without a
//! controller nothing is asked until Windows says that a device came (`look`), or with the switch off at all.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::SeqCst};
use std::time::{Duration, Instant};

use crate::util::{self, Bell};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    X,
    Y,
    /// The two above the triggers, and the triggers.
    Lb,
    Rb,
    Lt,
    Rt,
    /// The two small ones in the middle: they count as they are let go of, since held together they call Hull.
    View,
    Menu,
}

impl Button {
    pub fn is_way(self) -> bool {
        matches!(self, Button::Up | Button::Down | Button::Left | Button::Right)
    }

    /// Held, it goes on.
    fn repeats(self) -> bool {
        self.is_way() || matches!(self, Button::X | Button::Lt | Button::Rt)
    }
}

/// What the controller did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Heard {
    /// The buttons that call Hull were held.
    Called,
    /// A button; `true`: it is held, and this is one more time.
    Press(Button, bool),
    /// The right stick, up (above 0) or down: how far, times how long (seconds).
    Scroll(f32),
}

/// Where everything on a controller is (`XINPUT_GAMEPAD`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

pub const UP: u16 = 0x0001;
pub const DOWN: u16 = 0x0002;
pub const LEFT: u16 = 0x0004;
pub const RIGHT: u16 = 0x0008;
pub const MENU: u16 = 0x0010;
pub const VIEW: u16 = 0x0020;
pub const LB: u16 = 0x0100;
pub const RB: u16 = 0x0200;
pub const A: u16 = 0x1000;
pub const B: u16 = 0x2000;
pub const X: u16 = 0x4000;
pub const Y: u16 = 0x8000;

/// What calls Hull, held together, by its name in the settings. None of them is something to hold in a game: the sticks
/// pressed in are an ultimate in many, the Xbox button is Windows' and Steam's.
pub const CALLS: [(&str, u16); 4] = [("view-menu", VIEW | MENU), ("view-down", VIEW | DOWN), ("bumpers-down", LB | RB | DOWN), ("none", 0)];

/// They are held this long, in seconds.
pub const HOLD: f64 = 0.4;
/// A way or a button that goes on: the first time, then how often.
const AGAIN: f64 = 0.38;
const EVERY: f64 = 0.085;
/// How far the stick goes before it is a way, and how far back before it is none (parts of all the way). A stick that is a
/// little off its middle stays under both.
const FAR: f32 = 0.55;
const NEAR: f32 = 0.38;
/// The other direction has to be this much farther to take over.
const OTHER: f32 = 0.15;
const TRIGGER: u8 = 110;
const SCROLLS: f32 = 0.25;

impl State {
    /// Several controllers are one.
    fn with(self, o: State) -> State {
        let far = |a: i16, b: i16| if a.unsigned_abs() >= b.unsigned_abs() { a } else { b };
        State { buttons: self.buttons | o.buttons, lt: self.lt.max(o.lt), rt: self.rt.max(o.rt), lx: far(self.lx, o.lx), ly: far(self.ly, o.ly), rx: far(self.rx, o.rx), ry: far(self.ry, o.ry) }
    }

    /// Nobody touches it. (What the sticks say in their middle is not nothing.)
    fn rests(&self) -> bool {
        self.buttons == 0 && self.lt < TRIGGER && self.rt < TRIGGER && [self.lx, self.ly].iter().all(|v| part(*v).abs() < NEAR) && part(self.ry).abs() < SCROLLS
    }
}

/// A stick's value, -1 to 1.
fn part(v: i16) -> f32 {
    (v as f32 / 32767.0).max(-1.0)
}

/// Which way the left stick is pushed, when it was `now` before. Pure.
fn stick(x: f32, y: f32, now: Option<Button>) -> Option<Button> {
    let along = |b: Button| match b {
        Button::Left => -x,
        Button::Right => x,
        Button::Up => y,
        _ => -y,
    };
    let side = if x < 0.0 { Button::Left } else { Button::Right };
    let high = if y < 0.0 { Button::Down } else { Button::Up };
    let most = if x.abs() > y.abs() { side } else { high };
    match now {
        Some(n) if along(n) > NEAR && (most == n || along(most) < along(n) + OTHER) => Some(n),
        _ => (along(most) > FAR).then_some(most),
    }
}

/// One controller, as it is told where the buttons are. Pure.
#[derive(Default, Debug)]
pub struct Watch {
    /// Those that are down: since when they count, and when they do again.
    held: Vec<(Button, f64)>,
    stick: Option<Button>,
    /// The calling buttons are down since then, and have called.
    calling: Option<f64>,
    called: bool,
    /// What is down now does not count until everything was let go of.
    deaf: bool,
    /// View or Menu is down and nothing else was pressed with it.
    alone: Option<Button>,
    last: Option<f64>,
}

impl Watch {
    /// `ours`: one of Hull's windows is in front. `call`: the buttons that call it (0: none).
    pub fn feed(&mut self, now: f64, s: State, ours: bool, call: u16) -> Vec<Heard> {
        let mut out = Vec::new();
        let dt = self.last.replace(now).map_or(0.0, |l| (now - l).clamp(0.0, 0.1));
        if call != 0 && s.buttons & call == call {
            let since = *self.calling.get_or_insert(now);
            if !self.called && now - since >= HOLD {
                self.called = true;
                out.push(Heard::Called);
            }
        } else {
            (self.calling, self.called) = (None, false);
        }
        if !ours || self.called {
            self.held.clear();
            (self.stick, self.alone) = (None, None);
            self.deaf = !s.rests();
            return out;
        }
        if self.deaf {
            self.deaf = !s.rests();
            return out;
        }
        self.stick = stick(part(s.lx), part(s.ly), self.stick);
        let on = |bit: u16| s.buttons & bit != 0;
        let down: Vec<Button> = [
            (Button::Up, on(UP) || self.stick == Some(Button::Up)),
            (Button::Down, on(DOWN) || self.stick == Some(Button::Down)),
            (Button::Left, on(LEFT) || self.stick == Some(Button::Left)),
            (Button::Right, on(RIGHT) || self.stick == Some(Button::Right)),
            (Button::A, on(A)),
            (Button::B, on(B)),
            (Button::X, on(X)),
            (Button::Y, on(Y)),
            (Button::Lb, on(LB)),
            (Button::Rb, on(RB)),
            (Button::Lt, s.lt >= TRIGGER),
            (Button::Rt, s.rt >= TRIGGER),
        ]
        .into_iter()
        .filter_map(|(b, d)| d.then_some(b))
        .collect();
        // The small ones: alone, and let go of before they call.
        let small: Vec<Button> = [(Button::View, VIEW), (Button::Menu, MENU)].into_iter().filter(|b| on(b.1)).map(|b| b.0).collect();
        match (&small[..], self.alone) {
            ([], Some(b)) => {
                self.alone = None;
                out.push(Heard::Press(b, false));
            }
            ([], None) => {}
            ([one], None) if self.held.is_empty() && down.is_empty() => self.alone = Some(*one),
            ([one], Some(b)) if *one == b && down.is_empty() => {}
            // With another: neither counts, nor what is still down once they are up.
            _ => {
                self.alone = None;
                self.held.clear();
                self.deaf = true;
                return out;
            }
        }
        self.held.retain(|h| down.contains(&h.0));
        for b in down {
            match self.held.iter_mut().find(|h| h.0 == b) {
                None => {
                    self.held.push((b, now + AGAIN));
                    out.push(Heard::Press(b, false));
                }
                Some(h) if b.repeats() && now >= h.1 => {
                    h.1 = now + EVERY;
                    out.push(Heard::Press(b, true));
                }
                Some(_) => {}
            }
        }
        let y = part(s.ry);
        if y.abs() >= SCROLLS && dt > 0.0 {
            out.push(Heard::Scroll(y * dt as f32));
        }
        out
    }
}

/// How long until the controller is asked again. `touched`: how long ago something on it was. Pure.
fn pause(there: bool, off: bool, ours: bool, calling: bool, touched: Duration) -> Duration {
    Duration::from_millis(match (there, off) {
        (false, _) => 15_000,
        (_, true) => 3000,
        _ if ours && touched.as_secs() < 20 => 15,
        _ if ours || calling => 50,
        _ => 125,
    })
}

// ------------------------------------------------------------------------------------------------------------- the reader

static ON: AtomicBool = AtomicBool::new(false);
static CALL: AtomicU8 = AtomicU8::new(0);
/// Hull is being used with it though it is not in front (Windows did not let it).
static ANYWAY: AtomicBool = AtomicBool::new(false);
static CAME: AtomicBool = AtomicBool::new(true);
static BELL: Bell = Bell::new();
/// A controller that is only made up (the self-test).
static PRETEND: Mutex<Option<State>> = Mutex::new(None);

/// Listens or not, and for what: `call` is one of `CALLS`. `tell` hears what the controller does, on a thread of its own.
pub fn follow(on: bool, call: &str, tell: fn(Vec<Heard>)) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    CALL.store(CALLS.iter().position(|c| c.0 == call).unwrap_or(0) as u8, SeqCst);
    ON.store(on, SeqCst);
    CAME.store(true, SeqCst);
    if on && !STARTED.swap(true, SeqCst) {
        let _ = std::thread::Builder::new().name("hull-gamepad".into()).spawn(move || read(tell));
    }
    BELL.ring();
}

/// Everything on it counts, whatever is in front.
pub fn anyway(on: bool) {
    ANYWAY.store(on, SeqCst);
    BELL.ring();
}

/// A device came or went: is it a controller?
pub fn look() {
    CAME.store(true, SeqCst);
    BELL.ring();
}

/// Something of Hull's came to the front: it is asked more often from now on, not only at the next time.
pub fn wake() {
    BELL.ring();
}

/// A made-up controller (`None`: there is none), for the self-test.
pub fn pretend(s: Option<State>) {
    *PRETEND.lock().unwrap_or_else(|e| e.into_inner()) = s;
    BELL.ring();
}

#[repr(C)]
#[derive(Default)]
struct Told {
    packet: u32,
    pad: State,
}

type Ask = unsafe extern "system" fn(u32, *mut Told) -> u32;

/// Windows' own XInput, from Windows' folder and nowhere else.
fn xinput() -> Option<Ask> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{s, w};
    unsafe {
        let lib = LoadLibraryExW(w!("xinput1_4.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        GetProcAddress(lib, s!("XInputGetState")).map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, Ask>(f))
    }
}

/// Whether Windows has XInput, and how many controllers it knows of now (read by the self-test).
pub fn known() -> Option<usize> {
    let ask = xinput()?;
    Some((0..4).filter(|i| unsafe { ask(*i, &mut Told::default()) } == 0).count())
}

fn ours() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let h = unsafe { GetForegroundWindow() };
    ANYWAY.load(SeqCst) || !h.is_invalid() && util::window_pid(h) == std::process::id()
}

fn read(tell: fn(Vec<Heard>)) {
    let ask = xinput();
    crate::log!("controller: XInput {}", if ask.is_some() { "is there" } else { "is missing" });
    let start = Instant::now();
    let mut watch = Watch::default();
    // The places (of four) one is in. Asking for one that is not there takes Windows a while, so only these are asked,
    // until a device comes or goes.
    let mut there = [false; 4];
    let (mut looked, mut touched) = (Instant::now(), Instant::now());
    let mut had = 0;
    loop {
        if !ON.load(SeqCst) {
            watch = Watch::default();
            BELL.wait(Duration::from_secs(3600));
            continue;
        }
        if CAME.swap(false, SeqCst) || looked.elapsed().as_secs() >= 15 && !there.contains(&true) {
            there = [true; 4];
            looked = Instant::now();
        }
        let mut now: Option<State> = *PRETEND.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ask) = ask {
            for (i, t) in there.iter_mut().enumerate().filter(|t| *t.1) {
                let mut told = Told::default();
                *t = unsafe { ask(i as u32, &mut told) } == 0;
                if *t {
                    now = Some(now.unwrap_or_default().with(told.pad));
                }
            }
        }
        let n = there.iter().filter(|t| **t).count();
        if std::mem::replace(&mut had, n) != n {
            crate::log!("controllers: {n}");
        }
        let ours = ours();
        if let Some(s) = now {
            if !s.rests() {
                touched = Instant::now();
            }
            let heard = watch.feed(start.elapsed().as_secs_f64(), s, ours, CALLS[CALL.load(SeqCst) as usize % CALLS.len()].1);
            if !heard.is_empty() {
                tell(heard);
            }
        } else {
            watch = Watch::default();
        }
        BELL.wait(pause(now.is_some(), crate::ui::idle::screen_off(), ours, watch.calling.is_some(), touched.elapsed()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: State = State { buttons: 0, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 };

    fn b(buttons: u16) -> State {
        State { buttons, ..NONE }
    }

    /// What is heard when these are held one after the other, each so long (seconds).
    fn play(w: &mut Watch, from: f64, ours: bool, steps: &[(State, f64)]) -> (Vec<Heard>, f64) {
        let (mut t, mut out) = (from, Vec::new());
        for (s, long) in steps {
            let end = t + long;
            while t < end - 1e-9 {
                out.extend(w.feed(t, *s, ours, VIEW | MENU));
                t += 0.02;
            }
        }
        (out, t)
    }

    #[test]
    fn a_game_keeps_its_buttons() {
        let mut w = Watch::default();
        let all = [A, B, X, Y, LB, RB, UP, DOWN, LEFT, RIGHT, VIEW, MENU, LB | RB, VIEW | A, 0x40 | 0x80].map(|k| (b(k), 1.0));
        assert_eq!(play(&mut w, 0.0, false, &all).0, []);
        assert_eq!(play(&mut w, 100.0, false, &[(State { lx: 32767, lt: 255, ry: -32768, ..NONE }, 2.0)]).0, []);
    }

    #[test]
    fn both_held_call_hull_once() {
        let mut w = Watch::default();
        let (short, t) = play(&mut w, 0.0, false, &[(b(VIEW | MENU), 0.3), (NONE, 0.2), (b(VIEW), 0.3), (b(VIEW | MENU), 0.3), (NONE, 0.1)]);
        assert_eq!(short, [], "tapped");
        let (held, t) = play(&mut w, t, false, &[(b(VIEW), 0.1), (b(VIEW | MENU), 2.0)]);
        assert_eq!(held, [Heard::Called]);
        // Hull is in front by now: what is still down presses nothing, not even as it is let go of.
        let (after, t) = play(&mut w, t, true, &[(b(VIEW | MENU), 0.2), (b(MENU | A), 0.2), (NONE, 0.2)]);
        assert_eq!(after, []);
        assert_eq!(play(&mut w, t, true, &[(b(VIEW | MENU), 1.0), (b(VIEW), 0.5), (NONE, 0.1)]).0, [Heard::Called], "and again, to go back");
        assert_eq!(Watch::default().feed(0.0, b(VIEW | MENU), false, 0), [], "with none set");
        let mut w = Watch::default();
        assert!((0..200).all(|i| w.feed(i as f64 / 50.0, b(VIEW | MENU), false, 0).is_empty()));
    }

    #[test]
    fn what_was_down_before_does_not_count() {
        let mut w = Watch::default();
        let (_, t) = play(&mut w, 0.0, false, &[(b(A), 0.5)]);
        assert_eq!(play(&mut w, t, true, &[(b(A), 1.0), (NONE, 0.1), (b(A), 0.1)]).0, [Heard::Press(Button::A, false)]);
    }

    #[test]
    fn a_way_goes_on_while_it_is_held() {
        let mut w = Watch::default();
        let (h, t) = play(&mut w, 0.0, true, &[(NONE, 0.1), (b(RIGHT), 0.3), (NONE, 0.1)]);
        assert_eq!(h, [Heard::Press(Button::Right, false)]);
        let (h, t) = play(&mut w, t, true, &[(b(RIGHT), 1.0), (NONE, 0.1)]);
        assert_eq!(h[0], Heard::Press(Button::Right, false));
        assert!((5..=8).contains(&h[1..].len()) && h[1..].iter().all(|x| *x == Heard::Press(Button::Right, true)), "{h:?}");
        assert_eq!(play(&mut w, t, true, &[(b(A), 2.0)]).0, [Heard::Press(Button::A, false)], "A does not");
    }

    #[test]
    fn the_small_ones_count_alone_as_they_are_let_go_of() {
        let mut w = Watch::default();
        let (h, t) = play(&mut w, 0.0, true, &[(NONE, 0.1), (b(VIEW), 0.2)]);
        assert_eq!(h, []);
        let (h, t) = play(&mut w, t, true, &[(NONE, 0.1), (b(MENU), 0.1), (NONE, 0.1)]);
        assert_eq!(h, [Heard::Press(Button::View, false), Heard::Press(Button::Menu, false)]);
        assert_eq!(play(&mut w, t, true, &[(b(VIEW), 0.1), (b(VIEW | MENU), 0.1), (b(MENU), 0.1), (NONE, 0.1), (b(VIEW | A), 0.1), (NONE, 0.1)]).0, [], "together, too short to call");
    }

    #[test]
    fn a_stick_is_one_way_at_a_time() {
        assert_eq!(stick(0.2, -0.3, None), None, "off its middle");
        assert_eq!(stick(0.7, 0.1, None), Some(Button::Right));
        assert_eq!(stick(0.45, 0.1, None), None);
        assert_eq!(stick(0.45, 0.1, Some(Button::Right)), Some(Button::Right), "on its way back");
        assert_eq!(stick(0.3, 0.1, Some(Button::Right)), None);
        assert_eq!(stick(0.6, 0.68, Some(Button::Right)), Some(Button::Right), "not at the least slant");
        assert_eq!(stick(0.5, 0.8, Some(Button::Right)), Some(Button::Up));
        assert_eq!(stick(-0.9, 0.0, Some(Button::Right)), Some(Button::Left));
        assert_eq!(stick(0.0, -1.0, None), Some(Button::Down));
        let mut w = Watch::default();
        let (h, _) = play(&mut w, 0.0, true, &[(NONE, 0.1), (State { ly: i16::MIN, ..NONE }, 0.1), (NONE, 0.1), (State { ry: i16::MAX, ..NONE }, 0.1)]);
        assert_eq!(h[0], Heard::Press(Button::Down, false));
        let by: f32 = h[1..].iter().map(|x| if let Heard::Scroll(v) = x { *v } else { panic!("{x:?}") }).sum();
        assert!((0.07..0.13).contains(&by), "{by}");
    }

    #[test]
    fn it_is_asked_seldom_while_nobody_uses_it() {
        let s = Duration::from_secs;
        assert!(pause(false, false, true, false, s(0)) >= s(10), "there is none");
        assert!(pause(true, true, true, true, s(0)) >= s(1), "nobody sees the screen");
        let game = pause(true, false, false, false, s(0));
        assert!(game >= Duration::from_millis(100) && game.as_secs_f64() < HOLD / 2.0, "in a game: only for the call");
        assert!(pause(true, false, true, false, s(0)) < Duration::from_millis(20));
        assert!(pause(true, false, true, false, s(60)) > Duration::from_millis(40), "put down");
    }

    #[test]
    fn two_controllers_are_one() {
        let s = State { buttons: A, lx: -100, ..NONE }.with(State { buttons: B, lx: 90, lt: 7, ..NONE });
        assert_eq!((s.buttons, s.lx, s.lt), (A | B, -100, 7));
    }
}
