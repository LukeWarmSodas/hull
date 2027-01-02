//! What a tile's app itself offers, in the tile's menu: its jump list (see `sys::jumplist`).
//!
//! It is read as the right button goes down, on a thread of its own. The names take a few milliseconds and are nearly always
//! there when the button comes up and the menu opens; the menu never waits for them. Late, they come in beside what it has,
//! which stays where it is (`menu::add`). Their pictures take longer, and each comes to its place.

use std::cell::RefCell;

use super::menu::{self, Entry};
use super::opening::{self, Want};
use super::pins;
use crate::sys::apps::{self, Entry as App, Target};
use crate::sys::jumplist::{self, Group, Item};
use crate::sys::tasks::Picture;
use crate::util;

/// The most of them a menu shows.
const MOST: usize = 5;
/// Their numbers in the menu.
pub const FIRST: u32 = 1000;

struct Asked {
    n: u32,
    key: String,
    /// When, in seconds of `util::uptime`.
    at: f64,
    groups: Option<Vec<Group>>,
    /// None: still on its way; or it has none.
    pictures: Vec<Option<Option<Picture>>>,
    /// The menu that shows them.
    menu: Option<u32>,
}

thread_local! {
    static ASKED: RefCell<Option<Asked>> = const { RefCell::new(None) };
}

/// What the list of an app may be kept under, the likeliest first: what its window says, its pin's ID, what "All apps" calls
/// it, and its program's path. `own`: what a program without an ID goes by. Pure.
fn ids_of(key: &str, window: Option<&str>, index: &[App], own: impl Fn(&str) -> String) -> Vec<String> {
    let mut v: Vec<String> = window.map(str::to_string).into_iter().collect();
    if !pins::is_program(key) {
        v.push(key.to_string());
    } else {
        if util::file_name(key).eq_ignore_ascii_case("explorer.exe") {
            v.push("Microsoft.Windows.Explorer".into());
        }
        // Started without arguments: with some, it is something else the program can do.
        let named = index.iter().filter(|e| e.link.as_ref().is_some_and(|(p, args)| args.is_empty() && p.eq_ignore_ascii_case(key)));
        v.extend(named.filter_map(|e| if let Target::Shell(s) = &e.target { Some(s.clone()) } else { None }));
        v.extend([own(key), key.to_string()]);
    }
    let mut out: Vec<String> = Vec::new();
    v.into_iter().for_each(|i| if !out.iter().any(|o| o.eq_ignore_ascii_case(&i)) { out.push(i) });
    out
}

/// The list of this app is wanted (its pin's `key`, and the ID its window has). Asked for already and not shown yet, it is on
/// its way.
pub fn ask(key: &str, window: Option<&str>, index: &[App]) {
    // Pictures of Hull show nothing of whoever takes them.
    if super::shots::active() || super::film::on() || ASKED.with_borrow(|a| a.as_ref().is_some_and(|a| a.key == key && a.menu.is_none() && util::uptime() - a.at < 2.0)) {
        return;
    }
    let ids = ids_of(key, window, index, jumplist::id_of_program);
    let n = ASKED.with_borrow_mut(|a| {
        let n = a.as_ref().map_or(0, |a| a.n.wrapping_add(1));
        *a = Some(Asked { n, key: key.to_string(), at: util::uptime(), groups: None, pictures: Vec::new(), menu: None });
        n
    });
    let _ = std::thread::Builder::new().name("hull-jump-list".into()).spawn(move || {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let groups = jumplist::read(&ids, MOST);
        let whats: Vec<_> = groups.iter().flat_map(|g| &g.items).map(|i| i.what.clone()).collect();
        super::ui_call(move || came(n, groups));
        for (i, what) in whats.iter().enumerate() {
            let p = jumplist::picture(what);
            super::ui_call(move || pictured(n, i, p));
        }
    });
}

fn came(n: u32, groups: Vec<Group>) {
    let late = ASKED.with_borrow_mut(|a| {
        let a = a.as_mut().filter(|a| a.n == n)?;
        a.pictures = vec![None; groups.iter().map(|g| g.items.len()).sum()];
        let e = entries_of(&groups, &a.pictures);
        a.groups = Some(groups);
        a.menu.filter(|_| !e.is_empty()).map(|m| (m, e))
    });
    if let Some((menu, e)) = late {
        menu::add(menu, e);
    }
}

fn pictured(n: u32, i: usize, p: Option<Picture>) {
    let menu = ASKED.with_borrow_mut(|a| {
        let a = a.as_mut().filter(|a| a.n == n)?;
        *a.pictures.get_mut(i)? = Some(p.clone());
        a.menu
    });
    if let Some(m) = menu {
        menu::picture(m, FIRST + i as u32, p);
    }
}

/// The groups as rows, each under its heading. Pure.
fn entries_of(groups: &[Group], pictures: &[Option<Option<Picture>>]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut i = 0;
    for g in groups {
        out.push(Entry::Head(g.head.clone()));
        for item in &g.items {
            out.push(Entry::Own { id: FIRST + i as u32, label: item.name.clone(), picture: pictures.get(i).cloned().flatten() });
            i += 1;
        }
    }
    out
}

/// What is there of this app's list by now.
pub fn entries(key: &str) -> Vec<Entry> {
    ASKED.with_borrow(|a| a.as_ref().filter(|a| a.key == key).and_then(|a| Some(entries_of(a.groups.as_ref()?, &a.pictures))).unwrap_or_default())
}

/// The menu that was opened shows them: what comes late goes there.
pub fn shown(key: &str, menu: u32) {
    ASKED.with_borrow_mut(|a| a.iter_mut().filter(|a| a.key == key).for_each(|a| a.menu = Some(menu)));
}

/// One of them was chosen: it starts, in front. `name`: the app's (what the item says is nobody's business but the user's).
pub fn pick(id: u32, key: &str, name: &str) {
    let chosen: Option<Item> = ASKED.with_borrow(|a| a.as_ref().filter(|a| a.key == key)?.groups.as_ref()?.iter().flat_map(|g| &g.items).nth((id - FIRST) as usize).cloned());
    let Some(item) = chosen else { return };
    let (exe, app) = match apps::classify(key) {
        _ if pins::is_program(key) => (Some(key.to_string()), None),
        Target::Packaged(id) => (None, Some(id)),
        _ => (None, None),
    };
    opening::start(name, Want { exe: exe.clone(), id: app.clone() }, move || jumplist::start(&item.what, exe.as_deref(), app.as_deref()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::jumplist::What;

    #[test]
    fn where_an_apps_list_may_be() {
        let app = |name: &str, target: &str, program: &str, args: &str| App { name: name.into(), target: apps::classify(target), is_app: true, link: Some((program.into(), args.into())) };
        let index = [
            app("Browser", "Chrome", r"C:\Chrome\chrome.exe", ""),
            app("A site", "Chrome._crx_abc", r"C:\Chrome\chrome.exe", "--app-id=abc"),
            app("Word", "Microsoft.Office.WINWORD.EXE.15", r"C:\Office\WINWORD.EXE", ""),
        ];
        let of = |key: &str, window: Option<&str>| ids_of(key, window, &index, |e| format!("own:{e}"));
        assert_eq!(of(r"c:\chrome\CHROME.exe", None), ["Chrome", r"own:c:\chrome\CHROME.exe", r"c:\chrome\CHROME.exe"], "closed: as All apps has it");
        assert_eq!(of(r"C:\Chrome\chrome.exe", Some("chrome"))[0], "chrome");
        assert_eq!(of(r"C:\Chrome\chrome.exe", Some("chrome")).len(), 3, "the same one once");
        assert_eq!(of(r"C:\Windows\explorer.exe", None)[0], "Microsoft.Windows.Explorer");
        assert_eq!(of("Notes_1!App", Some("Notes_1!App")), ["Notes_1!App"]);
    }

    #[test]
    fn each_group_stands_under_its_heading() {
        let item = |s: &str| Item { name: s.into(), what: What::File(s.into()) };
        let groups = [Group { head: "Recent".into(), items: vec![item("a"), item("b")] }, Group { head: "Tasks".into(), items: vec![item("c")] }];
        let said: Vec<String> = entries_of(&groups, &[])
            .iter()
            .map(|e| match e {
                Entry::Head(s) => s.to_string(),
                Entry::Own { id, label, .. } => format!("{id} {label}"),
                _ => String::new(),
            })
            .collect();
        assert_eq!(said, ["Recent", "1000 a", "1001 b", "Tasks", "1002 c"]);
        assert!(entries_of(&[], &[]).is_empty(), "an app without a list has the menu it had");
    }
}
