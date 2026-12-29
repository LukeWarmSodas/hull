//! USB drives, and taking one out safely: Windows writes what is still to be written and lets go of the drive, or says that
//! something on it is in use.

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::core::{GUID, HSTRING, PCWSTR};

/// A USB drive: its number among the disks, its letters, and its name (the volume's, else the maker's).
#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    number: u32,
    pub letters: String,
    pub name: String,
}

impl Drive {
    /// "KINGSTON (E:)". Pure.
    pub fn label(&self) -> String {
        let l: Vec<String> = self.letters.chars().map(|c| format!("{c}:")).collect();
        format!("{} ({})", if self.name.is_empty() { "USB drive" } else { &self.name }, l.join(", "))
    }
}

/// GUID_DEVINTERFACE_DISK.
const DISKS: GUID = GUID::from_u128(0x53f56307_b6bf_11d0_94f2_00a0c91efb8b);

/// Asks a drive about itself: needs no rights, reads nothing from it.
fn ask<T: Default>(path: &str, code: u32, input: Option<&STORAGE_PROPERTY_QUERY>) -> Option<T> {
    unsafe {
        let h: HANDLE = CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None).ok()?;
        let mut out = T::default();
        let n = input.map_or(0, |_| size_of::<STORAGE_PROPERTY_QUERY>() as u32);
        let ok = DeviceIoControl(h, code, input.map(|i| i as *const _ as *const _), n, Some(&mut out as *mut T as *mut _), size_of::<T>() as u32, None, None).is_ok();
        let _ = CloseHandle(h);
        ok.then_some(out)
    }
}

fn number(path: &str) -> Option<u32> {
    ask::<STORAGE_DEVICE_NUMBER>(path, IOCTL_STORAGE_GET_DEVICE_NUMBER, None).map(|n| n.DeviceNumber)
}

fn on_usb(path: &str) -> bool {
    let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
    ask::<STORAGE_DEVICE_DESCRIPTOR>(path, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q)).is_some_and(|d| d.BusType == windows::Win32::Storage::FileSystem::BusTypeUsb)
}

fn volume_name(letter: char) -> String {
    let mut b = [0u16; 64];
    let _ = unsafe { GetVolumeInformationW(&HSTRING::from(format!("{letter}:\\")), Some(&mut b), None, None, None, None) };
    crate::util::from_wide(&b)
}

/// The USB drives with a letter, one for each disk however many letters it has.
pub fn drives() -> Vec<Drive> {
    let have = unsafe { GetLogicalDrives() };
    let mut out: Vec<Drive> = Vec::new();
    for letter in (0..26u8).filter(|i| have & 1 << i != 0).map(|i| (b'A' + i) as char) {
        // 2: removable, 3: fixed, as a large USB disk is.
        if !matches!(unsafe { GetDriveTypeW(&HSTRING::from(format!("{letter}:\\"))) }, 2 | 3) {
            continue;
        }
        let path = format!(r"\\.\{letter}:");
        if !on_usb(&path) {
            continue;
        }
        let Some(n) = number(&path) else { continue };
        match out.iter_mut().find(|d| d.number == n) {
            Some(d) => d.letters.push(letter),
            None => out.push(Drive { number: n, letters: letter.into(), name: volume_name(letter) }),
        }
    }
    out
}

/// The device a disk hangs on: what is unplugged.
fn device(disk: u32) -> Option<u32> {
    unsafe {
        let set = SetupDiGetClassDevsW(Some(&DISKS), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE).ok()?;
        let mut found = None;
        for i in 0.. {
            let mut face = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &DISKS, i, &mut face).is_err() {
                break;
            }
            // The path follows the size, which is that of the structure alone.
            let mut buf = vec![0u32; 512];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut info = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiGetDeviceInterfaceDetailW(set, &face, Some(detail), 2048, None, Some(&mut info)).is_err() {
                continue;
            }
            let path = PCWSTR(&raw const (*detail).DevicePath as *const u16).to_string().unwrap_or_default();
            if number(&path) == Some(disk) {
                let mut up = 0;
                if CM_Get_Parent(&mut up, info.DevInst, 0) == CR_SUCCESS {
                    found = Some(up);
                }
                break;
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        found
    }
}

/// Lets go of a drive. The error is for the user. Takes up to some seconds: a worker thread.
pub fn eject(d: &Drive) -> Result<(), String> {
    let first = d.letters.chars().next().unwrap_or('?');
    // Still the same one: another may have taken its number since.
    if number(&format!(r"\\.\{first}:")) != Some(d.number) || !on_usb(&format!(r"\\.\{first}:")) {
        return Err(format!("{} is gone already", d.label()));
    }
    let dev = device(d.number).ok_or("Windows does not know that drive")?;
    for n in 0..3 {
        if n > 0 {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let mut why = PNP_VETO_TYPE::default();
        let mut who = [0u16; 260];
        // Asked for the reason, Windows shows no window of its own.
        let r = unsafe { CM_Request_Device_EjectW(dev, Some(&mut why), Some(&mut who), 0) };
        if r == CR_SUCCESS && why == PNP_VETO_TYPE::default() {
            return Ok(());
        }
        crate::log!("eject {}: {r:?}, {why:?} {}", d.label(), crate::util::from_wide(&who));
    }
    Err(format!("{} is in use: close what is open on it", d.label()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_with_its_letters() {
        let d = |letters: &str, name: &str| Drive { number: 1, letters: letters.into(), name: name.into() }.label();
        assert_eq!((d("E", "KINGSTON").as_str(), d("EF", "").as_str()), ("KINGSTON (E:)", "USB drive (E:, F:)"));
    }

    #[test]
    fn the_disk_windows_is_on_is_no_usb_drive() {
        // Asked for real: the questions work, and the system's disk is never offered.
        let sys = std::env::var("SystemDrive").unwrap_or("C:".into());
        let path = format!(r"\\.\{sys}");
        let n = number(&path);
        assert!(n.is_some() && device(n.unwrap()).is_some());
        if !on_usb(&path) {
            assert!(drives().iter().all(|d| !d.letters.contains(&sys[..1])));
        }
    }
}
