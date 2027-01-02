//! Only the differences from Layout. The key is the target device path, never a display number.
use super::{BAR_ITEMS, Config, item_id, item_name, parse_list, unquote};
use std::collections::{BTreeMap, BTreeSet};

pub type Screens = BTreeMap<String, Screen>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hide {
    #[default]
    Never,
    Edge,
    Windows,
}

impl Hide {
    pub const ALL: [Hide; 3] = [Hide::Never, Hide::Edge, Hide::Windows];

    fn name(self) -> &'static str {
        match self {
            Hide::Never => "never",
            Hide::Edge => "edge",
            Hide::Windows => "windows",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Screen {
    pub dock: Option<bool>,
    pub bar: Option<bool>,
    pub dock_hide: Option<Hide>,
    pub bar_hide: Option<Hide>,
    pub omit: BTreeSet<String>,
}

impl Screen {
    pub fn read(&mut self, k: &str, v: &str) {
        let hide = || {
            let value = unquote(v);
            Hide::ALL.into_iter().find(|h| h.name() == value)
        };
        match k {
            "dock" => self.dock = v.parse().ok(),
            "bar" => self.bar = v.parse().ok(),
            "dock_hide" => self.dock_hide = hide(),
            "bar_hide" => self.bar_hide = hide(),
            "omit" if v.starts_with('[') && v.ends_with(']') => {
                self.omit = parse_list(v).iter().map(|s| item_id(s)).filter(|id| *id == "apps" || BAR_ITEMS.iter().any(|b| b.0 == *id)).map(String::from).collect();
            }
            _ => {}
        }
    }

    pub fn write(&self, text: &mut String, path: &str) {
        use std::fmt::Write;
        let _ = writeln!(text, "\n[[screen]]\ndevice = \"{}\"", path.replace('\\', "\\\\"));
        for (key, value) in [("dock", self.dock), ("bar", self.bar)] {
            if let Some(v) = value {
                let _ = writeln!(text, "{key} = {v}");
            }
        }
        for (key, value) in [("dock_hide", self.dock_hide), ("bar_hide", self.bar_hide)] {
            if let Some(v) = value {
                let _ = writeln!(text, "{key} = \"{}\"", v.name());
            }
        }
        if !self.omit.is_empty() {
            let list = self.omit.iter().map(|s| format!("\"{}\"", item_name(s))).collect::<Vec<_>>();
            let _ = writeln!(text, "omit = [{}]", list.join(", "));
        }
    }
}

impl Config {
    pub fn hiding(&self, dock: bool) -> Hide {
        match if dock { (self.dock_auto_hide, self.dock_hide_for_windows) } else { (self.bar_auto_hide, self.bar_hide_for_windows) } {
            (false, _) => Hide::Never,
            (true, false) => Hide::Edge,
            (true, true) => Hide::Windows,
        }
    }

    /// A later shared choice can catch up with an exception. Don't pin that choice on the next change.
    pub fn tidy_screens(&mut self) {
        let (dock, bar) = (self.hiding(true), self.hiding(false));
        self.screens.retain(|path, s| {
            if s.dock_hide == Some(dock) { s.dock_hide = None }
            if s.bar_hide == Some(bar) { s.bar_hide = None }
            if self.dock_all_monitors && s.dock == Some(true) { s.dock = None }
            if self.bar_all_monitors && s.bar == Some(true) { s.bar = None }
            !path.trim().is_empty() && !path.contains('"') && *s != Screen::default()
        });
    }

    /// Used by the picture and to decide whether omitting the last item empties a strip. The live bars
    /// keep the original indices (for moving items) and give the missing ones no width.
    pub fn without(&self, omit: &BTreeSet<String>) -> Config {
        let mut c = self.clone();
        for z in 0..super::ZONE_COUNT {
            c.zone_mut(z).retain(|id| !omit.contains(id));
        }
        if omit.contains("start") { c.start_button = "none".into() }
        if omit.contains("apps") { c.dock_apps = false }
        if omit.contains("shelf") { c.dock_shelf = "off".into() }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_differences_are_saved_by_path() {
        let c = Config::parse(r#"
            [[screen]]
            device = "\\\\?\\DISPLAY#AA#5&BB&0#{1}"
            dock = true
            bar_hide = "windows"
            omit = ["control", "start", "apps", "start", "unknown"]
            [[screen]]
            bar = false
            device = "other"
            [[screen]]
            device = "no differences"
            dock_hide = "never"
            bar = maybe
            [[screen]]
            dock = false
        "#);
        assert_eq!(c.screens.len(), 2);
        let s = &c.screens[r"\\?\display#aa#5&bb&0#{1}"];
        assert_eq!((s.dock, s.bar, s.dock_hide, s.bar_hide), (Some(true), None, None, Some(Hide::Windows)));
        assert_eq!(s.omit, ["status", "start", "apps"].map(String::from).into());
        let text = c.to_toml();
        assert!(text.ends_with("bar = false\n") || text.contains("device = \"other\"\nbar = false\n"));
        assert!(text.contains("omit = [\"apps\", \"start\", \"control\"]"));
        assert_eq!(Config::parse(&text), c);
        assert!(!Config::default().to_toml().contains("[[screen]]"));
    }

    #[test]
    fn shared_settings_catch_up_and_undo_leaves_other_screens_alone() {
        let mut c = Config::parse("[[screen]]\ndevice = \"a\"\ndock = true\nbar_hide = \"edge\"\n");
        let before = c.clone();
        c.dock_all_monitors = true;
        c.bar_auto_hide = true;
        c.tidy_screens();
        assert!(c.screens.is_empty());
        let after = c.clone();
        c.screens.entry("b".into()).or_default().bar = Some(false);
        c.dock_size = "large".into();
        let back = c.take_back(&before, &after);
        assert_eq!(back.screens["a"], before.screens["a"]);
        assert_eq!(back.screens["b"], c.screens["b"]);
        assert_eq!(back.dock_size, "large");
        assert!(!back.dock_all_monitors && !back.bar_auto_hide);
    }
}
