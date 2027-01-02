//! The Privacy page: what Hull keeps, what goes online and what it reads from Windows. Its switches are the rows of the
//! other pages themselves, with their keys and Undo. What is kept is a line in [`KEPT`], a switch a key in [`rows`].

use super::model::{self, Kind, Row, set};
use super::{Config, State, icon, with, with_app};
use crate::sys::{chosen, files, index, limits, plans};
use crate::ui::{App, clipboard, extras, island, shelf, spawn, ui_call};
use std::path::{Path, PathBuf};

/// How much there is of what Hull keeps.
#[derive(Default)]
pub(super) struct Counts {
    names: usize,
    todos: usize,
    events: usize,
    timers: usize,
    shelf: usize,
    files: OnDisk,
}

/// What only the disk knows, looked up off the UI thread when the page opens and after something was deleted.
#[derive(Clone, Copy, Default)]
struct OnDisk {
    reports: usize,
    held: usize,
    damaged: usize,
    /// A Claude Code that is connected asks Anthropic for its limits.
    claude: bool,
}

/// Something Hull keeps.
struct Kept {
    /// Its button's.
    key: &'static str,
    title: &'static str,
    info: &'static str,
    count: fn(&State) -> usize,
    /// On the UI thread, once it was asked twice.
    delete: fn(),
    /// It is there only now and then: no row while there is none.
    rare: bool,
}

const KEPT: [Kept; 9] = [
    Kept { key: "delete_copies", title: "Saved copies", info: "In the clipboard folder, encrypted for your Windows account: texts, pictures, and of copied files where they are. Pinned copies go too. What is on Windows' clipboard now stays.", count: |s| s.copies.0, delete: clipboard::delete_all, rare: false },
    Kept { key: "delete_chosen", title: "Remembered choices", info: "In the file chosen, encrypted for your Windows account: what you typed into the search and what you chose for it.", count: |s| s.chosen, delete: chosen::forget, rare: false },
    Kept { key: "delete_todos", title: "To-dos", info: "In plans.json, the finished ones too. Appointments stay.", count: |s| s.privacy.todos, delete: || extras::clear_plans(true), rare: false },
    Kept { key: "delete_events", title: "Appointments", info: "In plans.json: the ones you wrote in Hull. Your to-dos and other calendars stay.", count: |s| s.privacy.events, delete: || extras::clear_plans(false), rare: false },
    Kept { key: "delete_damaged", title: "Damaged to-do list", info: "plans.broken.json: a list Hull could not read and put aside for you.", count: |s| s.privacy.files.damaged, delete: delete_damaged, rare: true },
    Kept { key: "delete_timer", title: "Running timer", info: "In timer.txt, so that it goes on when Hull starts again. This stops it.", count: |s| s.privacy.timers, delete: extras::timer_stop, rare: true },
    Kept { key: "delete_reports", title: "AI limit reports", info: "In the limits folder. Connected tools can send new ones: disconnect them on the AI limits page to stop that. Files you made yourself and Codex's sessions stay.", count: |s| s.privacy.files.reports, delete: delete_reports, rare: false },
    Kept { key: "delete_shelf", title: "Files on the shelf", info: "In the shelf folder: where they are, and what has no other place, such as a picture dragged from a web page. That is deleted. Your own files stay where they are.", count: |s| s.privacy.shelf.max(s.privacy.files.held), delete: delete_shelf, rare: false },
    Kept { key: "delete_names", title: "File names for the search", info: "Only in memory, never on the disk, and gone when Hull stops. Cleared, the search finds no files until Hull starts again. The files and Windows' own index stay.", count: |s| s.privacy.names, delete: delete_names, rare: false },
];

pub(super) fn is_deletion(key: &str) -> bool {
    KEPT.iter().any(|k| k.key == key)
}

pub(super) fn delete(key: &str) {
    if let Some(k) = KEPT.iter().find(|k| k.key == key) {
        (k.delete)();
    }
}

/// How much there is of what Hull has in memory.
pub(super) fn count(a: &mut App) {
    let x = &a.extras;
    let now = Counts {
        names: a.files.iter().map(|f| f.len()).sum(),
        todos: x.plans.todos.len(),
        events: x.plans.own.len(),
        timers: usize::from(x.timer.is_some()),
        shelf: a.shelf.len(),
        files: a.settings.s.privacy.files,
    };
    a.settings.s.privacy = now;
}

/// And of what is on the disk.
pub(super) fn count_files() {
    let choice = super::config::get().limits_choice();
    spawn("hull-count-kept", move || {
        let claude = |p: &limits::Place| p.tool == limits::Tool::Claude && p.link == limits::Link::Ours;
        let now = OnDisk {
            reports: reports(&limits::folder()).map_or(0, |v| v.len()),
            held: files::kept().len(),
            damaged: usize::from(damaged().exists()),
            claude: limits::places(&choice).iter().any(claude),
        };
        ui_call(move || {
            with(|s| s.privacy.files = now);
        });
    });
}

/// Deletes files off the UI thread, says so when that did not work, and counts again.
fn delete_files(f: impl FnOnce() -> std::io::Result<()> + Send + 'static) {
    spawn("hull-delete-kept", move || {
        let failed = f().is_err();
        ui_call(move || {
            if failed {
                island::hint(icon::WARN, "Some of it could not be deleted");
            }
            count_files();
        });
    });
}

fn delete_names() {
    index::forget();
    with_app(|a| a.files.clear());
}

fn delete_shelf() {
    shelf::empty();
    delete_files(|| files::kept().into_iter().try_for_each(std::fs::remove_dir_all));
}

fn damaged() -> PathBuf {
    plans::path().with_extension("broken.json")
}

fn delete_damaged() {
    delete_files(|| std::fs::remove_file(damaged()));
}

fn delete_reports() {
    with_app(|a| {
        a.extras.limits.retain(|a| !written(&a.id));
        a.settings.s.accounts.retain(|a| !written(&a.id));
        extras::redraw(a, &["limits"]);
    });
    delete_files(|| reports(&limits::folder())?.into_iter().try_for_each(std::fs::remove_file));
}

fn written(name: &str) -> bool {
    limits::is_claude(name) || limits::is_antigravity(name)
}

/// Only the reports Hull wrote. Other files there can be the user's own work.
fn reports(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        if e.file_type()?.is_file() && e.file_name().to_str().is_some_and(written) {
            out.push(e.path());
        }
    }
    Ok(out)
}

const WEATHER: &str = "Weather: geocoding-api.open-meteo.com is asked where the town is, and api.open-meteo.com what the weather is there, every half hour while it shows. Empty: nobody is asked.";
const CALENDARS: &str = "Calendars: each one from the internet is asked at its own address, every half hour. A file is only read where it is.";
const UPDATES: &str = "Updates: api.github.com is asked for a newer version, and it is downloaded from github.com. Off: only when you press Check.";
const SEARCH: &str = "Web search: your browser opens the page, at www.google.com, duckduckgo.com, www.bing.com or search.brave.com. Nothing is sent before you choose that row.";

pub(super) fn rows(c: &Config, st: &State) -> Vec<Row> {
    use model::{P_ABOUT, P_DAY, P_ISLAND, P_TOOLS};
    let shared = |page, keys: &[&str]| model::rows(page, true, c, st, &[]).into_iter().filter(|r| matches!(r, Row::Set(s) if keys.contains(&s.key))).collect::<Vec<_>>();
    let mut v = vec![Row::Head("What stays on this PC"), Row::Note(r"In %LOCALAPPDATA%\Hull. Deleting asks once more, and Undo cannot bring it back.")];
    v.extend(shared(P_TOOLS, &["clipboard_history", "clipboard_skip_keys", "search_remember"]));
    for k in KEPT.iter() {
        let n = (k.count)(st);
        let kind = match n {
            0 if k.rare => continue,
            0 => Kind::Said("None"),
            _ if st.ask_delete == Some(k.key) => Kind::Button("Really delete?"),
            _ => Kind::Button("Delete all"),
        };
        let title = if n == 0 || k.rare { k.title.to_string() } else { format!("{} ({n})", k.title) };
        v.push(set(kind, k.key, &title, k.info, "clear delete forget remove local data"));
    }
    v.extend(shared(P_TOOLS, &["search_everywhere"]));

    v.push(Row::Head("What goes online, and only if you ask for it"));
    v.push(Row::Note(WEATHER));
    v.extend(shared(P_DAY, &["weather_place"]));
    v.push(Row::Note(CALENDARS));
    // The calendars there are have no key.
    v.extend(shared(P_DAY, &["calendar_add", ""]));
    if crate::ui::update::can() {
        v.push(Row::Note(UPDATES));
        v.extend(shared(P_ABOUT, &["updates"]));
    } else {
        v.push(Row::Note("Updates: off. Only a Hull its installer put there asks api.github.com and downloads from github.com."));
    }
    v.push(Row::Note(SEARCH));
    v.extend(shared(P_TOOLS, &["search_web"]));
    v.push(Row::Note("AI limits: Hull asks a connected Claude Code on this PC, which asks Anthropic, signed in as it is. Codex and Antigravity are not asked."));
    let claude = if st.privacy.files.claude { "Claude Code is connected" } else { "Claude Code is not connected" };
    v.push(set(Kind::Button("AI limits"), "to_limits", claude, "Connect it or let it go on the AI limits page.", "ai limits claude anthropic online"));

    v.push(Row::Head("What Hull looks at"));
    v.push(Row::Note("Notifications, as far as Windows lets it: for the panel, and for sign-in codes. Which programs use the microphone or the camera: Hull itself neither listens nor looks. The keys you press: only to know its shortcuts. Where fingers land on a touch screen: for the swipes from its edges. A game controller's buttons: in a game, only to know the ones that call Hull. Your Downloads folder, for the card of a file that has just arrived. None of this is written down."));
    v.extend(shared(P_ISLAND, &["island_codes", "island_in-use", "island_downloads"]));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every source file without its comments and its tests, which end with the next brace at the start of a line.
    fn sources() -> Vec<(String, String)> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for p in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if p.is_dir() { walk(&p, out) } else if p.extension().is_some_and(|e| e == "rs") { out.push(p) }
            }
        }
        let mut all = Vec::new();
        walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
        all.into_iter()
            .map(|p| {
                let (mut text, mut tests) = (String::new(), false);
                let source = std::fs::read_to_string(&p).unwrap();
                let mut lines = source.lines().peekable();
                while let Some(l) = lines.next() {
                    tests |= l == "#[cfg(test)]" && lines.peek().is_some_and(|n| n.contains("mod ") && n.ends_with('{'));
                    if !tests && !l.trim_start().starts_with("//") {
                        text += l;
                        text.push('\n');
                    }
                    tests &= l != "}";
                }
                (p.file_name().unwrap().to_string_lossy().into_owned(), text)
            })
            .collect()
    }

    fn host_at(s: &str) -> &str {
        s.split(|c: char| !c.is_ascii_alphanumeric() && !".-".contains(c)).next().unwrap_or("")
    }

    /// The hosts in a source: what `web` may ask, and every address. Not the names of XML schemas, which are never opened,
    /// nor made-up places (`.example`, `example.com`) for pictures of Hull.
    fn hosts(text: &str) -> Vec<&str> {
        let mut out: Vec<&str> = text.split("Host(\"").skip(1).map(host_at).collect();
        for how in ["http://", "https://", "webcal://", "ws://", "wss://"] {
            out.extend(text.match_indices(how).filter(|(i, _)| !text[..*i].trim_end_matches(['"', '\\']).ends_with("xmlns=")).map(|(i, _)| host_at(&text[i + how.len()..])));
        }
        out.retain(|h| h.contains('.') && !h.ends_with(".example") && *h != "example.com");
        out
    }

    #[test]
    fn every_host_in_the_source_is_named() {
        let c = Config::default();
        let st = super::super::on_test();
        let mut page = [UPDATES].map(String::from).to_vec();
        page.extend(rows(&c, &st.s).into_iter().filter_map(|r| if let Row::Note(t) = r { Some(t.to_string()) } else { None }));
        let page = page.join(" ");
        let named: Vec<&str> = page.split(|c: char| !c.is_ascii_alphanumeric() && !".-".contains(c)).map(|w| w.trim_end_matches('.')).collect();
        let sources = sources();
        let found: Vec<(&str, &str)> = sources.iter().flat_map(|(f, t)| hosts(t).into_iter().map(move |h| (f.as_str(), h))).collect();
        assert!(found.len() >= 9, "{found:?}");
        for (file, host) in found {
            // The weather's own page, opened in the browser.
            assert!(named.contains(&host) || host == "open-meteo.com", "{host} ({file}) is not on the Privacy page");
        }
        assert_eq!(hosts("get(\"https://new.host.org/x\") <a xmlns=\\\"http://a.b.c\\\">"), ["new.host.org"]);
    }

    #[test]
    fn only_one_file_goes_online() {
        const WAYS: [&str; 9] = ["WinHttp", "WinInet", "WinSock", "std::net", "TcpStream", "UdpSocket", "HttpClient", "URLDownload", "BackgroundTransfer"];
        for (file, text) in sources().iter().filter(|s| s.0 != "web.rs") {
            assert!(!WAYS.iter().any(|w| text.contains(w)) || file == "privacy.rs", "{file} goes online past sys/web.rs");
        }
    }

    #[test]
    fn all_that_is_kept_can_be_deleted_twice_asked() {
        let mut st = super::super::on_test();
        st.s.copies = (3, 1);
        st.s.chosen = 2;
        st.s.privacy = Counts { names: 5, todos: 1, events: 1, timers: 1, shelf: 2, files: OnDisk { reports: 1, held: 0, damaged: 1, claude: false } };
        let label = |st: &State, key: &str| {
            let all: Vec<_> = rows(&Config::default(), st).into_iter().filter_map(|r| if let Row::Set(s) = r { Some(s) } else { None }).filter(|s| s.key == key).collect();
            assert_eq!(all.len(), 1, "{key}");
            if let Kind::Button(l) = all[0].kind { l } else { "" }
        };
        for k in KEPT.iter() {
            st.s.ask_delete = None;
            assert_eq!(label(&st.s, k.key), "Delete all", "{}", k.key);
            st.s.ask_delete = Some(k.key);
            assert_eq!(label(&st.s, k.key), "Really delete?", "{}", k.key);
        }
    }

    #[test]
    fn the_switches_are_those_of_the_other_pages() {
        let (c, st) = (Config { calendars: vec!["https://a.example/x".into()], ..Config::default() }, super::super::on_test());
        let keys: Vec<&str> = rows(&c, &st.s).iter().filter_map(|r| if let Row::Set(s) = r { Some(s.key) } else { None }).collect();
        for k in ["clipboard_history", "clipboard_skip_keys", "search_remember", "search_everywhere", "weather_place", "calendar_add", "", "search_web", "island_codes", "island_in-use", "island_downloads"] {
            assert_eq!(keys.iter().filter(|x| **x == k).count(), 1, "{k}");
        }
        // Found in the search on their own page, each once.
        let found = model::find("clipboard", &c, &st.s, &[]);
        assert_eq!(found.iter().filter(|r| matches!(r, Row::Set(s) if s.key == "clipboard_history")).count(), 1);
    }

    #[test]
    fn only_hulls_reports_go() {
        let dir = std::env::temp_dir().join(format!("hull-privacy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["claude-123456ab.json", "antigravity.json", "my-limit.json", "other.json", "claude-backup.json"] {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        let mut files = reports(&dir).unwrap();
        files.sort();
        assert_eq!(files, [dir.join("antigravity.json"), dir.join("claude-123456ab.json")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn calendar_secrets_are_never_labels() {
        for p in ["https://example.org/a/secret", "https://example.org?secret", "https://secret@example.org/"] {
            assert_eq!(model::calendar_name(p), "From example.org");
        }
    }
}
