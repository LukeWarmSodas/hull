//! The control centre on its page of Settings: every page of it as it looks, to arrange there. What is where, and what a
//! control let go of somewhere becomes.

use crate::ui::config::{self, Config, PAGE};
use crate::ui::draw::R;
use crate::ui::itemdrag::{self, Source, Target};
use crate::ui::quick_view::{self, Placed};

/// Around a page's controls.
pub const PAD: f32 = 14.0;

pub enum On {
    /// A page's controls (from its corner, at their own size), how big they are drawn, and where the page ends among the entries.
    Page { placed: Vec<Placed>, k: f32, end: usize },
    /// Where a control begins a new page.
    New,
    Hidden,
}

pub struct Board {
    pub frame: R,
    pub on: On,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drop {
    At(usize),
    New,
    Hide,
}

/// Where a control let go of at (x, y) goes.
pub fn drop_at(boards: &[Board], x: f32, y: f32) -> Option<Drop> {
    let b = boards.iter().find(|b| b.frame.contains(x, y))?;
    Some(match &b.on {
        On::Page { placed, k, end } => Drop::At(quick_view::place_for(placed, *end, (x - b.frame.x - PAD) / k, (y - b.frame.y - PAD) / k)),
        On::New => Drop::New,
        On::Hidden => Drop::Hide,
    })
}

/// Puts a control there; one that was hidden shows. Pure.
pub fn place(c: &mut Config, id: &str, to: Drop) {
    let src = Source::Control(id.into());
    match to {
        Drop::At(i) => itemdrag::dropped(c, &src, Target::Controls(i)),
        Drop::New => {
            let old = c.controls.iter().position(|e| config::entry_id(e) == id).map(|i| c.controls.remove(i));
            c.controls.extend([PAGE.to_string(), old.unwrap_or_else(|| id.into())]);
        }
        Drop::Hide => itemdrag::dropped(c, &src, Target::Hide),
    }
    config::tidy_pages(&mut c.controls);
}

/// One place along, over a page's end too. Pure.
pub fn step(c: &mut Config, id: &str, d: i32) {
    if let Some(i) = c.controls.iter().position(|e| config::entry_id(e) == id) {
        if let Some(j) = i.checked_add_signed(d as isize).filter(|j| *j < c.controls.len()) {
            c.controls.swap(i, j);
            config::tidy_pages(&mut c.controls);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_move_between_pages() {
        let mut c = Config { controls: ["wifi:m", "dnd", "|", "mic"].map(String::from).to_vec(), ..Default::default() };
        // To the second page, keeping its size; to a page of its own; hidden; back.
        place(&mut c, "wifi", Drop::At(3));
        assert_eq!(c.controls, ["dnd", "|", "wifi:m", "mic"]);
        place(&mut c, "wifi", Drop::New);
        assert_eq!(c.controls, ["dnd", "|", "mic", "|", "wifi:m"]);
        place(&mut c, "wifi", Drop::Hide);
        assert_eq!(c.controls, ["dnd", "|", "mic"]);
        place(&mut c, "wifi", Drop::At(0));
        assert_eq!(c.controls, ["wifi", "dnd", "|", "mic"]);
        // By the keyboard: along, over the page's end, and no further than the first.
        step(&mut c, "dnd", 1);
        assert_eq!(c.controls, ["wifi", "|", "dnd", "mic"]);
        step(&mut c, "wifi", -1);
        assert_eq!(c.controls, ["wifi", "|", "dnd", "mic"]);
    }

    #[test]
    fn a_drop_finds_its_place() {
        let controls = ["wifi:m", "bluetooth:m", "|", "mic"].map(String::from).to_vec();
        let (placed, _) = quick_view::layout(&controls, 0, 0.0, 0.0, quick_view::INNER, |_| Some(quick_view::MOST));
        let b = [
            Board { frame: R::new(100.0, 100.0, 300.0, 120.0), on: On::Page { placed, k: 0.9, end: 2 } },
            Board { frame: R::new(100.0, 240.0, 300.0, 40.0), on: On::New },
            Board { frame: R::new(100.0, 300.0, 300.0, 40.0), on: On::Hidden },
        ];
        assert_eq!(drop_at(&b, 120.0, 130.0), Some(Drop::At(0)));
        assert_eq!(drop_at(&b, 390.0, 210.0), Some(Drop::At(2)));
        assert_eq!((drop_at(&b, 200.0, 250.0), drop_at(&b, 200.0, 310.0), drop_at(&b, 20.0, 20.0)), (Some(Drop::New), Some(Drop::Hide), None));
    }
}
