//! USB drives and memory cards, and taking one out safely: Windows writes what is still to be written and lets go of the drive, or says that
//! something on it is in use.

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::core::{GUID, HSTRING, PCWSTR};

/// A USB drive or a card: its number among the disks, its letters, its name (the volume's), and its room, of all its letters
/// together (`total` 0: Windows cannot read it, as one that is locked).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    pub number: u32,
    pub letters: String,
    pub name: String,
    pub free: u64,
    pub total: u64,
    /// A card in a reader that is part of the PC: only the card leaves, not its reader.
    pub card: bool,
}

impl Drive {
    /// "KINGSTON (E:)". Pure.
    pub fn label(&self) -> String {
        let l: Vec<String> = self.letters.chars().map(|c| format!("{c}:")).collect();
        let plain = if self.card { "Memory card" } else { "USB drive" };
        format!("{} ({})", if self.name.is_empty() { plain } else { &self.name }, l.join(", "))
    }

    /// "14.2 GB free". Pure.
    pub fn room(&self) -> String {
        if self.total == 0 { "Locked or not formatted".into() } else { format!("{} free", super::load::size(self.free)) }
    }

    /// Where it is opened. Pure.
    pub fn root(&self) -> String {
        format!("{}:\\", self.letters.chars().next().unwrap_or('?'))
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

/// What of it can be taken out, if anything.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaves {
    Drive,
    Card,
}

/// By what it hangs on, and whether Windows calls it removable: a card's reader and the soldered storage of a small PC hang on the
/// same kind of bus, and only the card is. Pure.
fn leaves(bus: STORAGE_BUS_TYPE, removable: bool) -> Option<Leaves> {
    match bus {
        b if b == BusTypeUsb => Some(Leaves::Drive),
        b if removable && (b == BusTypeSd || b == BusTypeMmc) => Some(Leaves::Card),
        _ => None,
    }
}

fn bus(path: &str) -> Option<STORAGE_BUS_TYPE> {
    let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
    ask::<STORAGE_DEVICE_DESCRIPTOR>(path, IOCTL_STORAGE_QUERY_PROPERTY, Some(&q)).map(|d| d.BusType)
}

/// Whether something is in it: a card reader has its letters without a card, too.
fn filled(path: &str) -> bool {
    ask::<u32>(path, IOCTL_STORAGE_CHECK_VERIFY2, None).is_some()
}

/// (what is free, all of it), 0 when it cannot be read.
fn room(letter: char) -> (u64, u64) {
    let (mut free, mut total) = (0, 0);
    let _ = unsafe { GetDiskFreeSpaceExW(&HSTRING::from(format!("{letter}:\\")), Some(&mut free), Some(&mut total), None) };
    (free, total)
}

/// The disk Windows runs from: never offered, also when it is a USB drive.
fn windows_disk() -> Option<u32> {
    number(&format!(r"\\.\{}", std::env::var("SystemDrive").unwrap_or("C:".into())))
}

fn volume_name(letter: char) -> String {
    let mut b = [0u16; 64];
    let _ = unsafe { GetVolumeInformationW(&HSTRING::from(format!("{letter}:\\")), Some(&mut b), None, None, None, None) };
    crate::util::from_wide(&b)
}

/// The USB drives and cards with a letter, one for each disk however many letters it has. One that sleeps may wake for it: a
/// worker thread.
pub fn drives() -> Vec<Drive> {
    let have = unsafe { GetLogicalDrives() };
    let own = windows_disk();
    let mut out: Vec<Drive> = Vec::new();
    for letter in (0..26u8).filter(|i| have & 1 << i != 0).map(|i| (b'A' + i) as char) {
        // 2: removable, 3: fixed, as a large USB disk is.
        let kind = unsafe { GetDriveTypeW(&HSTRING::from(format!("{letter}:\\"))) };
        if !matches!(kind, 2 | 3) {
            continue;
        }
        let path = format!(r"\\.\{letter}:");
        let Some(what) = bus(&path).and_then(|b| leaves(b, kind == 2)) else { continue };
        let Some(n) = number(&path).filter(|n| Some(*n) != own) else { continue };
        if !filled(&path) {
            continue;
        }
        let (free, total) = room(letter);
        match out.iter_mut().find(|d| d.number == n) {
            Some(d) => {
                d.letters.push(letter);
                d.free += free;
                d.total += total;
            }
            None => out.push(Drive { number: n, letters: letter.into(), name: volume_name(letter), free, total, card: what == Leaves::Card }),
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

/// Lets go of a card: nobody else may use it, what is to be written is, and the reader gives it out where it can. None: something
/// on it is in use.
fn release_card(d: &Drive) -> Option<()> {
    struct Held(HANDLE);
    impl Drop for Held {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    let tell = |h: &Held, code: u32| unsafe { DeviceIoControl(h.0, code, None, 0, None, 0, None, None) };
    let mut all = Vec::new();
    for l in d.letters.chars() {
        // To read and to write: else it cannot be held.
        let h = unsafe { CreateFileW(&HSTRING::from(format!(r"\\.\{l}:")), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None) };
        let h = Held(h.ok()?);
        tell(&h, FSCTL_LOCK_VOLUME).ok()?;
        all.push(h);
    }
    for h in &all {
        tell(h, FSCTL_DISMOUNT_VOLUME).ok()?;
    }
    if let Some(Err(e)) = all.first().map(|h| tell(h, IOCTL_STORAGE_EJECT_MEDIA)) {
        // It is written and let go of all the same.
        crate::log!("eject a card: its reader says {e}");
    }
    Some(())
}

/// What is said of one that something still uses.
fn in_use(d: &Drive) -> String {
    format!("{} is in use: close what is open on it", d.label())
}

/// Lets go of a drive. The error is for the user. Takes up to some seconds: a worker thread.
pub fn eject(d: &Drive) -> Result<(), String> {
    let first = format!(r"\\.\{}:", d.letters.chars().next().unwrap_or('?'));
    // Still the same one: another may have taken its number since.
    let what = bus(&first).and_then(|b| leaves(b, d.card));
    if number(&first) != Some(d.number) || what != Some(if d.card { Leaves::Card } else { Leaves::Drive }) {
        return Err(format!("{} is gone already", d.label()));
    }
    if d.card {
        return release_card(d).ok_or_else(|| in_use(d));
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
    Err(in_use(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_with_its_letters() {
        let d = |letters: &str, name: &str, card| Drive { letters: letters.into(), name: name.into(), card, ..Default::default() };
        assert_eq!((d("E", "KINGSTON", false).label().as_str(), d("EF", "", false).label().as_str()), ("KINGSTON (E:)", "USB drive (E:, F:)"));
        assert_eq!((d("G", "", true).label().as_str(), d("EF", "", false).root().as_str()), ("Memory card (G:)", "E:\\"));
    }

    #[test]
    fn says_how_much_is_free() {
        let d = |free, total| Drive { free, total, ..Default::default() }.room();
        assert_eq!((d(14 << 30, 29 << 30).as_str(), d(0, 29 << 30).as_str(), d(0, 0).as_str()), ("14.0 GB free", "0 B free", "Locked or not formatted"));
    }

    #[test]
    fn what_is_built_in_is_never_offered() {
        for b in [BusTypeNvme, BusTypeSata, BusTypeAta, BusTypeRAID, BusTypeScsi, BusTypeVirtual] {
            assert_eq!((leaves(b, false), leaves(b, true)), (None, None), "{b:?}");
        }
        // A large USB disk is a fixed one to Windows, and so is soldered storage, on the same bus as a card.
        assert_eq!((leaves(BusTypeUsb, false), leaves(BusTypeUsb, true)), (Some(Leaves::Drive), Some(Leaves::Drive)));
        for b in [BusTypeSd, BusTypeMmc] {
            assert_eq!((leaves(b, false), leaves(b, true)), (None, Some(Leaves::Card)));
        }
    }

    #[test]
    fn the_disk_windows_is_on_is_no_usb_drive() {
        // Asked for real: the questions work, and the system's disk is never offered.
        let sys = std::env::var("SystemDrive").unwrap_or("C:".into());
        let path = format!(r"\\.\{sys}");
        let n = number(&path);
        assert!(n.is_some() && device(n.unwrap()).is_some());
        assert!(n == windows_disk() && filled(&path) && room(sys.chars().next().unwrap()).1 > 0);
        assert!(drives().iter().all(|d| Some(d.number) != n && !d.letters.contains(&sys[..1])));
    }
}
