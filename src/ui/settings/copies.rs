//! Settings > Updates and about: a copy of the settings saved and loaded, and everything put back. Windows asks where; the
//! file is read, checked and written off the UI thread. What was loaded is one step for Undo.

use super::{apply, config, icon, with, with_app};
use crate::ui::{extras, island, spawn, ui_call};
use config::portable;
use std::path::PathBuf;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FileOpenDialog, FileSaveDialog, IFileDialog, SIGDN_FILESYSPATH};
use windows::core::{PCWSTR, w};

/// Windows' dialog for a copy: where to save one under `name`, or which to load.
fn choose(name: Option<PCWSTR>) -> Option<PathBuf> {
    let owner = with_app(|a| a.settings.hwnd)?;
    unsafe {
        let (class, more, title) = if name.is_some() { (&FileSaveDialog, FOS_OVERWRITEPROMPT, w!("Save a copy")) } else { (&FileOpenDialog, FOS_FILEMUSTEXIST, w!("Load a copy")) };
        let d: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT | FOS_NOCHANGEDIR | more).ok()?;
        d.SetTitle(title).ok()?;
        d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Hull settings"), pszSpec: w!("*.toml") }]).ok()?;
        d.SetDefaultExtension(w!("toml")).ok()?;
        if let Some(n) = name {
            d.SetFileName(n).ok()?;
        }
        d.Show(Some(owner)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = PathBuf::from(crate::util::pwstr_to_string(p));
        CoTaskMemFree(Some(p.0 as *const _));
        Some(path)
    }
}

/// Said under the rows ("": nothing).
fn tell(t: String) {
    with(|s| s.told = t);
}

/// `look`: only the colours, the fonts, the corners and the glass.
pub(super) fn save(look: bool) {
    tell(String::new());
    let Some(path) = choose(Some(if look { w!("Hull look.toml") } else { w!("Hull settings.toml") })) else { return };
    let text = portable::export(&config::get(), look);
    spawn("hull-save-copy", move || {
        let done = portable::save(&path, &text);
        ui_call(move || match done {
            Ok(()) => island::hint(icon::CHECK, "Copy saved"),
            Err(e) => tell(format!("No copy was saved. {e}")),
        });
    });
}

pub(super) fn load() {
    tell(String::new());
    let Some(path) = choose(None) else { return };
    spawn("hull-load-copy", move || {
        let read = portable::read(&path);
        ui_call(move || {
            // Closed meanwhile: there would be no Undo.
            if with_app(|a| a.settings.s.pres.open) != Some(true) {
                return;
            }
            match read {
                Ok(copy) => {
                    apply(|c| *c = copy.apply(c));
                    island::hint(icon::CHECK, "Copy loaded. Undo brings your settings back");
                    let left = copy.left_out();
                    tell(if left.is_empty() { left } else { format!("The copy is loaded, but not all that is in it. {left}") });
                }
                Err(e) => tell(format!("Nothing was changed. {e}")),
            }
        });
    });
}

/// `all`: the pinned apps, the calendars and the accounts too.
pub(super) fn reset(all: bool) {
    apply(|c| portable::reset(c, all));
    extras::ask_limits();
    island::hint(icon::CHECK, "As it came. Undo brings your settings back");
}

#[cfg(test)]
mod tests {
    use super::super::model::{self, Kind, P_ABOUT, Row};
    use super::*;

    #[test]
    fn what_was_left_out_is_said_and_a_reset_asks_twice() {
        let (c, mut st) = (config::Config::default(), super::super::on_test());
        let told = |rows: &[Row]| rows.iter().filter(|r| matches!(r, Row::Told(_))).count();
        let label = |rows: &[Row], key: &str| rows.iter().find_map(|r| if let Row::Set(s) = r { (s.key == key).then(|| if let Kind::Button(l) = s.kind { l } else { "" }) } else { None }).unwrap();
        let v = model::rows(P_ABOUT, true, &c, &st.s, &[]);
        assert_eq!((told(&v), label(&v, "reset_all"), label(&v, "reset_own")), (0, "Put back", "Put back"));
        st.s.told = "Nothing was changed.".into();
        st.s.ask_delete = Some("reset_own");
        let v = model::rows(P_ABOUT, true, &c, &st.s, &[]);
        assert_eq!((told(&v), label(&v, "reset_all"), label(&v, "reset_own")), (1, "Put back", "Really?"));
        for (q, key) in [("import settings", "load_copy"), ("another pc", "save_copy"), ("share theme", "save_look"), ("reset everything", "reset_all")] {
            assert!(model::find(q, &c, &st.s, &[]).iter().any(|r| matches!(r, Row::Set(s) if s.key == key)), "{q}");
        }
    }
}
