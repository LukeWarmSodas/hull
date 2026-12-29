//! Windows' power mode (Settings > System > Power: Best power efficiency, Balanced, Best performance) and keeping the PC
//! awake.
//!
//! The power mode is the "overlay scheme" on top of the power plan, set with `PowerSetActiveOverlayScheme` from powrprof.dll
//! (exported and used by Settings itself, though not in the SDK headers, so it is looked up at run time). Keeping awake is
//! `SetThreadExecutionState` on the UI thread, held while Hull runs. Sleep, sign out, restart and shut down are here too
//! ([`leave`]), for every button and command that does one.

use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::core::{GUID, s, w};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Efficiency,
    Balanced,
    Performance,
}

const EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
const PERFORMANCE: GUID = GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238);

type GetFn = unsafe extern "system" fn(*mut GUID) -> u32;
type SetFn = unsafe extern "system" fn(GUID) -> u32;

fn proc_addr(name: windows::core::PCSTR) -> Option<unsafe extern "system" fn() -> isize> {
    unsafe {
        let lib = LoadLibraryW(w!("powrprof.dll")).ok()?;
        GetProcAddress(lib, name)
    }
}

pub fn get() -> Option<Mode> {
    let f: GetFn = unsafe { std::mem::transmute(proc_addr(s!("PowerGetEffectiveOverlayScheme"))?) };
    let mut g = GUID::zeroed();
    if unsafe { f(&mut g) } != 0 {
        return None;
    }
    Some(if g == EFFICIENCY {
        Mode::Efficiency
    } else if g == PERFORMANCE {
        Mode::Performance
    } else {
        Mode::Balanced
    })
}

pub fn set(m: Mode) -> bool {
    let Some(p) = proc_addr(s!("PowerSetActiveOverlayScheme")) else { return false };
    let f: SetFn = unsafe { std::mem::transmute(p) };
    let g = match m {
        Mode::Efficiency => EFFICIENCY,
        Mode::Balanced => GUID::zeroed(),
        Mode::Performance => PERFORMANCE,
    };
    unsafe { f(g) == 0 }
}

/// Keeps the PC and screen awake (`true`) or lets them sleep as usual again.
pub fn keep_awake(on: bool) {
    unsafe {
        SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS });
    }
}

/// Ways to leave the PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    Sleep,
    Hibernate,
    SignOut,
    Restart,
    ShutDown,
}

/// Whether this PC sleeps with its screen off and everything else on ("Modern Standby", most laptops of today). Those have no
/// other sleep, and `SetSuspendState` only says no ("not supported").
pub fn modern_standby() -> bool {
    use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
    let mut c = SYSTEM_POWER_CAPABILITIES::default();
    unsafe { GetPwrCapabilities(&mut c) != 0 && c.AoAc != 0 }
}

pub fn can_hibernate() -> bool {
    unsafe { windows::Win32::System::Power::IsPwrHibernateAllowed() != 0 }
}

/// Turns on a right this process has but does not use by itself (`SE_SHUTDOWN_NAME`...).
pub fn allow(right: windows::core::PCWSTR) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, GetLastError, HANDLE};
    use windows::Win32::Security::{AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token).is_err() {
            return false;
        }
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Attributes: SE_PRIVILEGE_ENABLED, ..Default::default() }] };
        // It succeeds without having done it, too: the last error tells.
        let ok = LookupPrivilegeValueW(None, right, &mut p.Privileges[0].Luid).is_ok() && AdjustTokenPrivileges(token, false, Some(&p), 0, None, None).is_ok() && GetLastError() == ERROR_SUCCESS;
        let _ = CloseHandle(token);
        ok
    }
}

/// Until no key or button is down (two seconds at the most): the Enter that asked for sleep would wake the PC as it comes up.
fn hands_off() {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    for _ in 0..40 {
        if !(1..255).any(|k| unsafe { GetAsyncKeyState(k) } < 0) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(400));
}

/// The self-test's: with a list here, `leave` only writes down what it was asked for.
pub static TRYING: std::sync::Mutex<Option<Vec<Leave>>> = std::sync::Mutex::new(None);

/// Leaves the PC. Takes a moment, and sleeping returns only once the PC is awake again where it sleeps the old way: not for the
/// UI thread. The error is for the user.
pub fn leave(how: Leave) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Power::SetSuspendState;
    use windows::Win32::UI::WindowsAndMessaging::*;
    if let Ok(mut t) = TRYING.lock()
        && let Some(t) = t.as_mut()
    {
        t.push(how);
        return Ok(());
    }
    let suspend = |hibernate: bool| {
        if !allow(windows::Win32::Security::SE_SHUTDOWN_NAME) {
            return Err("Windows does not let Hull do that".to_string());
        }
        hands_off();
        if unsafe { SetSuspendState(hibernate.into(), 0, 0) } != 0 { Ok(()) } else { Err(windows::core::Error::from_thread().message()) }
    };
    match how {
        Leave::Hibernate if !can_hibernate() => Err("Hibernation is off in Windows".into()),
        Leave::Hibernate => suspend(true),
        // The PC goes to sleep by itself as its screen goes off. Any window can ask for that, one of this thread's at once.
        Leave::Sleep if modern_standby() => unsafe {
            let h = CreateWindowExW(Default::default(), w!("STATIC"), None, WS_POPUP, 0, 0, 0, 0, None, None, None, None).map_err(|e| e.message())?;
            hands_off();
            DefWindowProcW(h, WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
            let _ = DestroyWindow(h);
            Ok(())
        },
        Leave::Sleep => suspend(false),
        // Without /f: a program with something unsaved can still say so.
        Leave::SignOut | Leave::Restart | Leave::ShutDown => {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let args: &[&str] = match how {
                Leave::SignOut => &["/l"],
                Leave::Restart => &["/r", "/t", "0"],
                _ => &["/s", "/t", "0"],
            };
            let out = std::process::Command::new("shutdown.exe").args(args).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| e.to_string())?;
            if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
        }
    }
}
