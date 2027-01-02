//! The one next step a notification of Hull's own offers, as a button on it: a little more time when a timer is over, the
//! video call of an appointment. While the step makes sense the notification is in the panel too, button and all.

use super::draw::{self, R, Text, icon, round, theme};
use super::notif::Item;
use super::{App, extras, gdi, island, opening, with_app};
use crate::sys::calls::Call;
use crate::sys::{apps, when};

/// How much longer a timer that is over goes on, and for how long after it that is offered (minutes).
const MORE: i64 = 5;
const OFFERED: i64 = 30;

#[derive(Clone, Debug)]
pub enum Step {
    /// The timer that is over goes on for a little, under its name.
    More { name: String, until: i64 },
    /// The appointment's call, until the appointment is over.
    Join { call: Call, until: i64 },
}

impl Step {
    pub fn more(name: &str, now: i64) -> Step {
        Step::More { name: name.to_string(), until: now + OFFERED }
    }

    pub fn join(call: Call, start: i64, end: i64) -> Step {
        // One that says nothing of its end is taken for an hour.
        Step::Join { call, until: if end > start { end } else { start + 60 } }
    }

    fn label(&self) -> String {
        match self {
            Step::More { .. } => format!("{MORE} more minutes"),
            Step::Join { .. } => "Join".into(),
        }
    }

    /// Whether it still makes sense: not when its time is over, nor for a timer when another one runs. Pure.
    fn stands(&self, now: i64, timer: bool) -> bool {
        match self {
            Step::More { until, .. } => now < *until && !timer,
            Step::Join { until, .. } => now < *until,
        }
    }
}

/// Where the button is at the right of a notification's pill or card, `high` being how tall it is.
pub fn place(s: &Step, r: R, high: f32) -> R {
    let w = draw::measure(&s.label(), &text(false)) + 24.0;
    R::new(r.right() - 12.0 - w, r.cy() - high / 2.0, w, high)
}

fn text(hot: bool) -> Text {
    Text::new(12.0, if hot { theme::text() } else { theme::text_2() }).w(500).center()
}

pub fn draw(c: &mut draw::Canvas, s: &Step, r: R, hot: bool) {
    c.card(r, round::ROW, hot, 0.0);
    c.text(&s.label(), r.x, r.y, r.w, r.h, &text(hot));
}

/// Windows numbers its notifications from 1; ours in the panel have the numbers at the other end.
const OURS: u32 = 0xF000_0000;

pub fn is_ours(id: u32) -> bool {
    id >= OURS
}

/// Tells the user, with a button, and keeps it in the panel, where `later` is what it says (not "in 5 min", which is wrong
/// soon).
pub fn tell(mut item: Item, later: String) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(OURS);
    item.id = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst).max(OURS);
    with_app(|a| {
        // Pictures and self-tests have notifications of their own.
        if !super::notif::SAMPLES.load(std::sync::atomic::Ordering::SeqCst) {
            a.notif.items.insert(0, Item { body: later, ..item.clone() });
            redraw(a);
        }
    });
    super::popup::note(item);
}

/// Ours among the panel's, which are about to be read anew: they stay at the top.
pub fn ours(items: &[Item]) -> Vec<Item> {
    items.iter().filter(|i| is_ours(i.id)).cloned().collect()
}

fn redraw(a: &App) {
    gdi::invalidate(a.topbar.hwnd);
    gdi::invalidate(a.notif.panel);
}

fn stands(a: &App, s: &Step) -> bool {
    s.stands(extras::now(), a.extras.timer.is_some())
}

/// Takes those out of the panel whose step makes no sense any more (once a second).
pub fn tidy() {
    with_app(|a| {
        let gone: Vec<u32> = a.notif.items.iter().filter(|i| is_ours(i.id) && !i.step.as_ref().is_some_and(|s| stands(a, s))).map(|i| i.id).collect();
        if !gone.is_empty() {
            a.notif.items.retain(|i| !gone.contains(&i.id));
            redraw(a);
        }
    });
}

/// The button was pressed.
pub fn take(item: &Item) {
    let Some(step) = item.step.clone() else { return };
    let id = item.id;
    match step {
        Step::More { name, .. } => {
            super::notif::take_out(id);
            // Another one was started while this was on the screen: that one is not stopped for it.
            if with_app(|a| a.extras.timer.is_some()).unwrap_or(true) {
                island::hint(icon::TIMER, "Another timer is running");
            } else {
                extras::timer_start(MORE as u64 * 60, &name);
            }
        }
        Step::Join { call, .. } => {
            super::notif::close(false);
            opening::start("the call", Default::default(), move || {
                // What goes wrong is logged, and would name the address.
                apps::open_uri(call.address()).map_err(|e| e.replace(call.address(), "its address"))?;
                // Until it has opened it stays within reach.
                super::ui_call(move || super::notif::take_out(id));
                Ok(())
            });
        }
    }
}

/// What a reminder says of its time in the panel: "15:00 to 15:45". Pure.
pub fn from_to(start: i64, end: i64, h24: bool) -> String {
    use crate::sys::ics::time_said;
    if end > start && end - start < when::DAY { format!("{} to {}", time_said(start, h24), time_said(end, h24)) } else { time_said(start, h24) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_offered_while_it_makes_sense() {
        let more = Step::more("tea", 100);
        assert!(more.stands(100, false) && more.stands(129, false));
        assert!(!more.stands(130, false) && !more.stands(101, true), "long over, or another timer runs");
        let call = crate::sys::calls::find("https://zoom.us/j/1").unwrap();
        let join = Step::join(call.clone(), 100, 145);
        assert!(join.stands(95, true) && join.stands(144, false), "before it begins and to its end, whatever the timer does");
        assert!(!join.stands(145, false));
        assert!(Step::join(call, 100, 100).stands(159, false), "it did not say when it ends");
    }

    #[test]
    fn ours_stay_when_the_list_is_read_anew() {
        let item = |id| Item { id, ..Default::default() };
        let v: Vec<u32> = ours(&[item(OURS + 1), item(7), item(OURS), item(0)]).iter().map(|i| i.id).collect();
        assert_eq!(v, [OURS + 1, OURS]);
    }

    #[test]
    fn the_button_leaves_room_for_the_words() {
        let more = Step::more("", 0);
        for r in [R::new(28.0, 28.0, 420.0, 64.0), R::new(42.0, 80.0, 352.0, 52.0)] {
            let b = place(&more, r, 28.0);
            assert!(b.x > r.x + 180.0 && b.right() < r.right() && b.y > r.y && b.bottom() < r.bottom(), "{b:?}");
        }
    }

    #[test]
    fn when_it_is() {
        assert_eq!(from_to(900, 945, true), "15:00 to 15:45");
        assert_eq!(from_to(900, 900, true), "15:00");
    }
}
