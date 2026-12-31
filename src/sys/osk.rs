//! Windows' touch keyboard. A program's own text field, which Windows knows nothing of, has to ask for it.

use windows::UI::ViewManagement::InputPane;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::IInputPaneInterop;

fn pane(hwnd: HWND) -> windows::core::Result<InputPane> {
    let of: IInputPaneInterop = windows::core::factory::<InputPane, IInputPaneInterop>()?;
    unsafe { of.GetForWindow(hwnd) }
}

/// Brings it up for a window that has the keyboard focus. Whether Windows did.
pub fn show(hwnd: HWND) -> bool {
    let r = pane(hwnd).and_then(|p| p.TryShow());
    crate::log!("touch keyboard: {}", match &r {
        Ok(true) => "shown".into(),
        Ok(false) => "Windows did not show it".into(),
        Err(e) => e.message(),
    });
    r.unwrap_or(false)
}

pub fn hide(hwnd: HWND) {
    let _ = pane(hwnd).and_then(|p| p.TryHide());
}
