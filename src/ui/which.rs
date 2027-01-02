//! Which disk, network adapter and graphics card their items are about: chosen from the item's menu or in Settings, where there
//! is more than one. What was chosen and is not there now stays chosen: until it is back, the item is as it comes.

use std::cell::RefCell;

use super::config::{self, Config};
use super::menu::{self, At, Entry, Mark};
use crate::sys::load::{self, Device, Load};

/// The items this is for, and what their setting is called in the Settings window.
const ITEMS: [(&str, &str); 3] = [("disk", "which_disk"), ("network", "which_network"), ("gpu", "which_gpu")];

thread_local! {
    /// What there is to choose from, by `ITEMS`, as of the last reading that had any.
    static THERE: RefCell<[Vec<Device>; 3]> = const { RefCell::new([const { Vec::new() }; 3]) };
}

pub fn key_of(item: &str) -> Option<&'static str> {
    ITEMS.iter().find(|i| i.0 == item).map(|i| i.1)
}

pub fn item_of(key: &str) -> Option<&'static str> {
    ITEMS.iter().find(|i| i.1 == key).map(|i| i.0)
}

/// What is chosen, by its lasting name. Empty: nothing.
pub fn chosen<'a>(c: &'a Config, item: &str) -> &'a str {
    match item {
        "disk" => &c.disk_volume,
        "network" => &c.network_adapter,
        _ => &c.gpu_card,
    }
}

pub fn set(c: &mut Config, item: &str, id: String) {
    *match item {
        "disk" => &mut c.disk_volume,
        "network" => &mut c.network_adapter,
        _ => &mut c.gpu_card,
    } = id;
}

/// What an item is about while nothing is chosen.
fn by_itself(item: &str) -> &'static str {
    match item {
        "disk" => "The fullest drive",
        "network" => "Automatic",
        _ => "The busiest card",
    }
}

/// What a reading found. Pure.
fn found(l: &Load) -> [Vec<Device>; 3] {
    let drives = l.disks.iter().chain(&l.sticks).filter(|d| !d.volume.is_empty());
    [
        drives.map(|d| Device { id: d.volume.clone(), name: format!("{}: ({})", d.letter, load::size(d.total)) }).collect(),
        l.adapters.iter().map(|a| a.0.clone()).collect(),
        l.cards.iter().map(|a| a.0.clone()).collect(),
    ]
}

/// There is a new reading. True: there is something else to choose from than before.
pub fn heard(l: &Load) -> bool {
    THERE.with_borrow_mut(|t| {
        let mut other = false;
        for (was, is) in t.iter_mut().zip(found(l)) {
            // Empty: not asked this time, or not known yet.
            if !is.is_empty() && *was != is {
                (*was, other) = (is, true);
            }
        }
        other
    })
}

/// The choices for an item, the first being none of them; empty when there is nothing to choose. Pure.
fn offer(item: &str, there: &[Device], chosen: &str) -> Vec<Device> {
    if there.len() < 2 && chosen.is_empty() {
        return Vec::new();
    }
    std::iter::once(Device { id: String::new(), name: by_itself(item).into() }).chain(there.iter().cloned()).collect()
}

pub fn choices(c: &Config, item: &str) -> Vec<Device> {
    let Some(i) = ITEMS.iter().position(|x| x.0 == item) else { return Vec::new() };
    THERE.with_borrow(|t| offer(item, &t[i], chosen(c, item)))
}

/// Which of `all` the item is about now: what is chosen, or the first when that is not there. Pure.
fn at(all: &[Device], chosen: &str) -> usize {
    all.iter().position(|d| d.id == chosen).unwrap_or(0)
}

/// What the item is about now, for Settings.
pub fn said(c: &Config, item: &str) -> String {
    let all = choices(c, item);
    all.get(at(&all, chosen(c, item))).map(|d| d.name.clone()).unwrap_or_else(|| by_itself(item).into())
}

/// Rows for a menu, numbered from `first`, and what each stands for.
pub fn rows(c: &Config, item: &str, first: u32) -> (Vec<Entry>, Vec<Device>) {
    let all = choices(c, item);
    let on = at(&all, chosen(c, item));
    let icon = super::topbar::icon_of(item);
    (all.iter().enumerate().map(|(i, d)| Entry::choice(first + i as u32, icon, d.name.as_str(), i == on)).collect(), all)
}

/// The menu of its row in Settings.
pub fn open(item: &'static str, title: &str, at: (i32, i32), apply: impl FnOnce(String) + 'static) {
    let (e, all) = rows(&config::get(), item, 1);
    if !e.is_empty() {
        menu::open((title.into(), String::new(), Some(Mark::Icon(super::topbar::icon_of(item)))), e, At::Point(at.0, at.1), move |pick| {
            if let Some(d) = all.into_iter().nth(pick as usize - 1) {
                apply(d.id);
            }
        }, || {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(id: &str) -> Device {
        Device { id: id.into(), name: id.to_uppercase() }
    }

    #[test]
    fn offered_only_where_there_is_a_choice() {
        assert!(offer("gpu", &[], "").is_empty() && offer("gpu", &[d("a")], "").is_empty());
        let all = offer("gpu", &[d("a"), d("b")], "");
        assert_eq!(all.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["The busiest card", "A", "B"]);
        // The one that was chosen is away, and only one is left: it can still be taken back.
        assert_eq!(offer("gpu", &[d("a")], "b").len(), 2);
    }

    #[test]
    fn what_is_away_stays_chosen() {
        let all = offer("network", &[d("a"), d("b")], "b");
        assert_eq!((at(&all, "b"), at(&all, "gone"), at(&all, "")), (2, 0, 0));
    }

    #[test]
    fn a_reading_that_did_not_ask_changes_nothing() {
        let l = Load { cards: vec![(d("a"), 0.1), (d("b"), 0.2)], ..Default::default() };
        assert!(heard(&l) && !heard(&l));
        assert!(!heard(&Load::default()));
        assert_eq!(choices(&Config::default(), "gpu").len(), 3);
        assert!(choices(&Config::default(), "cpu").is_empty());
    }

    #[test]
    fn each_has_a_place_in_the_file() {
        let mut c = Config::default();
        for (item, key) in ITEMS {
            set(&mut c, item, item.into());
            assert_eq!((chosen(&c, item), item_of(key), key_of(item)), (item, Some(item), Some(key)));
        }
    }
}
