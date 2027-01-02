//! Apps whose notifications were silenced, each from one of its notifications (`[popups] quiet`). They go straight to the
//! panel: no pop-up, and the app's tile has its dot all the same.
//!
//! An app is known by its ID, a program that only has a tray icon by its path. Each is kept as "ID|name", the name being what
//! Settings calls it. All of it is pure.

use super::config::Config;

/// A part of a path without the version in it: "app-1.0.9163" and "124.0.6367.91" are nothing but one, "Tool_1.2.0.0_x64"
/// has one in its middle.
fn unversioned(part: &str) -> String {
    let version = |p: &str| {
        let p = p.strip_prefix("app-").or(p.strip_prefix('v')).unwrap_or(p);
        p.contains('.') && p.starts_with(|c: char| c.is_ascii_digit()) && p.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    };
    part.split('_').filter(|p| !version(p)).collect::<Vec<_>>().join("_")
}

/// What an app is still called after an update: some have their version in the path they go by.
fn steady(id: &str) -> String {
    let id = id.to_lowercase();
    if !id.contains('\\') {
        return id;
    }
    id.split('\\').map(unversioned).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\\")
}

fn split(entry: &str) -> (&str, &str) {
    entry.split_once('|').unwrap_or((entry, ""))
}

/// What Settings calls it: its name, else its ID.
pub fn name(entry: &str) -> &str {
    let (id, name) = split(entry);
    if name.is_empty() { id } else { name }
}

/// Whether the app with this ID was silenced.
pub fn is(c: &Config, id: &str) -> bool {
    !id.is_empty() && c.quiet.iter().any(|e| steady(split(e).0) == steady(id))
}

/// Silences it, or lets it speak again.
pub fn set(c: &mut Config, id: &str, name: &str, on: bool) {
    c.quiet.retain(|e| steady(split(e).0) != steady(id));
    if on && !id.is_empty() {
        // One line of the file, in quotes.
        let clean = |s: &str| s.chars().filter(|c| !c.is_control() && !"\"|".contains(*c)).collect::<String>();
        c.quiet.push(format!("{}|{}", clean(id), clean(name).trim()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_silenced_by_its_id_and_comes_back() {
        let mut c = Config::default();
        assert!(!is(&c, "Studio.App_abc!App") && !is(&c, ""));
        set(&mut c, "Studio.App_abc!App", "Studio \"Pro\" | one\n", true);
        set(&mut c, r"C:\Tools\talk #2\talk.exe", "", true);
        // As after a restart.
        c = Config::parse(&c.to_toml());
        assert!(is(&c, "studio.app_ABC!App") && is(&c, r"C:\Tools\talk #2\talk.exe"));
        assert!(!is(&c, "Studio.App_abc!Other") && !is(&c, "Studio") && !is(&c, ""));
        assert_eq!(c.quiet.iter().map(|e| name(e)).collect::<Vec<_>>(), ["Studio Pro  one", r"C:\Tools\talk #2\talk.exe"]);
        // Twice is once, and back is as before.
        set(&mut c, "Studio.App_abc!App", "Studio", true);
        assert_eq!(c.quiet.len(), 2);
        set(&mut c, "STUDIO.App_abc!App", "", false);
        set(&mut c, r"C:\Tools\talk #2\talk.exe", "", false);
        assert_eq!(c, Config::default());
    }

    #[test]
    fn an_update_does_not_let_it_speak_again() {
        let same = |a: &str, b: &str| {
            let mut c = Config::default();
            set(&mut c, a, "x", true);
            is(&c, b)
        };
        assert!(same(r"C:\Users\me\AppData\Local\Talk\app-1.0.9163\Talk.exe", r"C:\Users\me\AppData\Local\Talk\app-1.0.9170\Talk.exe"));
        assert!(same(r"{6D809377-6AF0-444B-8957-A3773F02200E}\Web\124.0.6367.91\web.exe", r"{6D809377-6AF0-444B-8957-A3773F02200E}\Web\125.0.1.2\web.exe"));
        assert!(same(r"C:\Program Files\WindowsApps\Pub.Tool_1.2.0.0_x64__abc\tool.exe", r"C:\Program Files\WindowsApps\Pub.Tool_1.3.0.0_x64__abc\tool.exe"));
        assert!(!same(r"C:\Apps\one\run.exe", r"C:\Apps\two\run.exe"), "another program of the same name");
        assert!(!same("Pub.Tool_abc!App", "Pub.Tool2_abc!App"));
    }
}
