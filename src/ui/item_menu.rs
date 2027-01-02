//! The menu of an item on the bar or the dock (a right click): open it, Windows' settings for it, where it sits, and take
//! it away.

use super::config;
use super::draw::icon;
use super::menu::{self, At, Entry, Mark};
use super::screens::Anchor;

/// The same side of the other one: from the dock to the bar, from the bar to the dock.
pub fn across(zone: Option<usize>) -> usize {
    match zone {
        Some(0) => 5,
        Some(1) => 3,
        Some(2) => 4,
        Some(5) => 0,
        Some(3) => 1,
        _ => 2,
    }
}

/// Where the numbers of these rows begin: MB/s or Mbit/s, and which one it is about (as many as there are).
const UNITS: u32 = 20;
const WHICH: u32 = 30;

pub fn for_item(item: &str, at: Anchor) {
    let Some((id, label)) = config::BAR_ITEMS.iter().find(|b| b.0 == item).copied() else { return };
    let c = config::get();
    let zone = c.zone_of(id);
    let uri = super::quick::settings_uri(id);
    let mut e = Vec::new();
    if super::quick::Detail::of(id).is_some() || matches!(id, "status" | "battery" | "clock" | "island" | "bell" | "search" | "desktops" | "event") {
        e.push(Entry::item(1, super::topbar::icon_of(id), "Open"));
    }
    if id == "bin" {
        super::bin::look();
        e.push(Entry::item(1, icon::FOLDER, "Open"));
        if super::bin::holds().things > 0 {
            e.push(Entry::item(7, icon::TRASH, "Empty"));
        }
    }
    if !uri.is_empty() {
        e.push(Entry::item(2, icon::SETTINGS, "Windows settings"));
    }
    if id == "tray" || id == "desktops" || id == "media" || id == "island" || super::extras::is_mine(id) {
        e.push(Entry::item(3, icon::SLIDERS, "Hull settings"));
    }
    if !e.is_empty() {
        e.push(Entry::Sep);
    }
    // The sizes it can have.
    let sizes = config::sizes_offered(id);
    if sizes.len() > 1 {
        for (i, s) in sizes.iter().enumerate() {
            let icon = match s {
                config::Size::Small => icon::SIZE_S,
                config::Size::Medium => icon::SIZE_M,
                _ => icon::SIZE_L,
            };
            e.push(Entry::choice(10 + i as u32, icon, config::size_word(&c, id, *s), c.item_size(id) == *s));
        }
        e.push(Entry::Sep);
    }
    // Which disk, adapter or card it is about, and how the network is told.
    let (rows, which) = super::which::rows(&c, id, WHICH);
    if !rows.is_empty() {
        e.extend(rows);
        e.push(Entry::Sep);
    }
    if id == "network" {
        for (i, unit) in ["MB/s", "Mbit/s"].into_iter().enumerate() {
            e.push(Entry::choice(UNITS + i as u32, icon::TRAFFIC, unit, c.network_bits == (i == 1)));
        }
        e.push(Entry::Sep);
    }
    let on_dock = zone.is_some_and(|z| z >= 3);
    e.push(Entry::item(4, if on_dock { icon::BAR } else { icon::DOCK }, if on_dock { "Move to the top bar" } else { "Move to the dock" }));
    e.push(Entry::item(5, icon::PENCIL, "Arrange items"));
    e.push(Entry::item(6, icon::MINUS, "Remove"));
    let place = match zone {
        Some(0..=2) => "On the top bar",
        Some(_) => "On the dock",
        None => "",
    };
    let place = if id == "bin" { super::bin::holds().said() } else { place.into() };
    menu::open((label.into(), place, Some(Mark::Icon(super::topbar::icon_of(id)))), e, At::Bar(at), move |pick| match pick {
        1 => match id {
            "status" | "battery" => super::quick::toggle(),
            "clock" | "island" | "event" => super::calendar::toggle(),
            "bell" => super::notif::toggle_panel(),
            "search" => super::launcher::toggle(),
            "desktops" => super::overview::toggle(),
            "bin" => super::bin::open(),
            _ => super::quick::toggle_detail(id),
        },
        2 => super::opening::uri(uri),
        3 if id == "island" => super::settings::open_at("island"),
        3 if matches!(id, "weather" | "event" | "timer" | "todo") => super::settings::open_at("day"),
        3 if id == "limits" => super::settings::open_at("limits"),
        3 if super::extras::is_mine(id) => super::settings::open_item(id),
        3 => super::settings::open(),
        4 => {
            config::update(|c| {
                let to = across(c.zone_of(id));
                c.set_zone(id, Some(to));
            });
            super::apply_layout_change();
        }
        5 => super::settings::open_item(id),
        6 => {
            config::update(|c| c.set_zone(id, None));
            super::apply_layout_change();
        }
        7 => super::bin::ask_to_empty(at),
        n if n >= WHICH => {
            if let Some(d) = which.into_iter().nth((n - WHICH) as usize) {
                config::update(|c| super::which::set(c, id, d.id));
                super::apply_layout_change();
            }
        }
        n if n >= UNITS => {
            config::update(|c| c.network_bits = n > UNITS);
            super::apply_layout_change();
        }
        n if n >= 10 => {
            if let Some(s) = config::sizes_offered(id).get(n as usize - 10) {
                config::update(|c| c.set_item_size(id, *s));
                super::apply_layout_change();
            }
        }
        _ => {}
    }, || {});
}
