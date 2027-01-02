//! How busy the PC is: processor, graphics card, memory, disks and network. Each reading is compared with the one before, so whoever wants
//! them keeps a `Meter`. A reading takes a millisecond or two; it is made only while something shows it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Display::{DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME, DisplayConfigGetDeviceInfo};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_InstanceId};
use windows::Win32::Foundation::{FILETIME, LUID};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeNameForVolumeMountPointW};
use windows::Win32::System::Performance::{PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Disk {
    pub letter: char,
    /// The volume name stays with the drive even if another takes its letter.
    pub volume: String,
    pub free: u64,
    pub total: u64,
}

/// A name to show and an identity to keep, independent of the name and of this boot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

impl Load {
    /// The drive with this volume name, or the fullest one inside the PC when there is none such: a full stick is no news.
    pub fn disk(&self, volume: &str) -> Option<&Disk> {
        let chosen = self.disks.iter().chain(&self.sticks).find(|d| !volume.is_empty() && d.volume == volume);
        chosen.or_else(|| self.disks.iter().max_by(|a, b| a.full().total_cmp(&b.full())))
    }

    /// Takes the numbers of these instead of the busiest card's and all adapters', where they are there.
    pub fn choose(&mut self, card: &str, adapter: &str) {
        if let Some((d, v)) = self.cards.iter().find(|(d, _)| d.id == card) {
            self.gpu = Some(*v);
            self.card = Some(d.clone());
        }
        if let Some((d, v)) = self.adapters.iter().find(|(d, _)| d.id == adapter) {
            (self.down, self.up) = *v;
            self.adapter = Some(d.clone());
        }
    }

    /// What programs can still have.
    pub fn memory_free(&self) -> u64 {
        self.memory_total.saturating_sub(self.memory_used)
    }
}

impl Disk {
    /// How full it is, 0 to 1.
    pub fn full(&self) -> f32 {
        if self.total == 0 { 0.0 } else { 1.0 - self.free as f32 / self.total as f32 }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Load {
    /// 0 to 1.
    pub cpu: f32,
    /// How fast the processor runs, in MHz, over all its cores (None: not asked, or not known yet).
    pub mhz: Option<u32>,
    /// 0 to 1, of the busiest graphics card (None: not asked, not known yet, or Windows does not tell).
    pub gpu: Option<f32>,
    pub memory: f32,
    pub memory_used: u64,
    pub memory_total: u64,
    /// Each on its own: the graphics cards, and the network adapters with the bytes a second they take in and send.
    pub cards: Vec<(Device, f32)>,
    pub adapters: Vec<(Device, (u64, u64))>,
    /// The one `gpu`, or `down` and `up`, are about. None: no certain one.
    pub card: Option<Device>,
    pub adapter: Option<Device>,
    /// The drives inside the PC, by letter, and those that can be taken out.
    pub disks: Vec<Disk>,
    pub sticks: Vec<Disk>,
    /// Bytes a second.
    pub down: u64,
    pub up: u64,
}

/// What a reading is to have beside the processor and the memory, which cost nothing: the rest is what takes time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Want {
    /// The processor's, in MHz.
    pub speed: bool,
    pub gpu: bool,
    pub net: bool,
    pub disks: bool,
}

#[derive(Default)]
pub struct Meter {
    /// Idle and all processor time so far.
    cpu: Option<(u64, u64)>,
    speed: Option<Speed>,
    engines: Option<Engines>,
    net: Option<(Vec<Traffic>, Instant)>,
    /// The cards by the numbers Windows gives them until it restarts.
    names: HashMap<(u32, u32), Option<Device>>,
    /// Those inside the PC, and those that can be taken out.
    disks: Option<([Vec<Disk>; 2], Instant)>,
}

/// How long the disks are taken to be as full as they were: they change slowly, and asking can wake one that sleeps.
const DISKS_FOR: Duration = Duration::from_secs(30);

fn ticks(f: FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

/// The busy part of the time between two readings (idle, all). Pure.
fn busy(before: (u64, u64), now: (u64, u64)) -> f32 {
    let (idle, all) = (now.0.saturating_sub(before.0), now.1.saturating_sub(before.1));
    if all == 0 { 0.0 } else { (1.0 - idle as f32 / all as f32).clamp(0.0, 1.0) }
}

fn cpu_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = Default::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    // The kernel's time has the idle time in it.
    Some((ticks(idle), ticks(kernel) + ticks(user)))
}

/// Some of Windows' performance counters, read together. Closed when this goes.
struct Counters(PDH_HQUERY);

impl Counters {
    fn open() -> Option<Counters> {
        let mut q = PDH_HQUERY::default();
        (unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut q) } == 0).then_some(Counters(q))
    }

    /// By its English name, whatever language Windows has.
    fn add(&self, name: PCWSTR) -> Option<PDH_HCOUNTER> {
        let mut c = PDH_HCOUNTER::default();
        (unsafe { PdhAddEnglishCounterW(self.0, name, 0, &mut c) } == 0).then_some(c)
    }

    fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.0) == 0 }
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.0);
        }
    }
}

/// How much of one processor core a program takes, in percent, over a while. Windows says it of programs too that Hull may not open,
/// as its compositor ("dwm"). For self-tests.
pub fn of_program(name: &str, over: std::time::Duration) -> Option<f64> {
    let all = Counters::open()?;
    let took = all.add(PCWSTR(crate::util::wide(&format!(r"\Process({name})\% Processor Time")).as_ptr()))?;
    if !all.collect() {
        return None;
    }
    std::thread::sleep(over);
    let mut v = PDH_FMT_COUNTERVALUE::default();
    // PDH_FMT_NOCAP100: more than one core is more than 100%.
    let ok = all.collect() && unsafe { PdhGetFormattedCounterValue(took, PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000), None, &mut v) } == 0;
    ok.then(|| unsafe { v.Anonymous.doubleValue })
}

/// The processor's speed as Task Manager reckons it: the speed it is made for, times how much of that it does. Both are
/// Windows' performance counters; what `CallNtPowerInformation` calls the current speed never moves on many PCs.
struct Speed {
    all: Counters,
    share: PDH_HCOUNTER,
    made_for: PDH_HCOUNTER,
}

impl Speed {
    /// Takes a tenth of a second the first time.
    fn open() -> Option<Speed> {
        let all = Counters::open()?;
        let share = all.add(w!(r"\Processor Information(_Total)\% Processor Performance"))?;
        let made_for = all.add(w!(r"\Processor Information(_Total)\Processor Frequency"))?;
        Some(Speed { all, share, made_for })
    }

    /// Since the last time it was asked; the first time there is nothing to compare with.
    fn read(&self) -> Option<u32> {
        let value = |c: PDH_HCOUNTER| unsafe {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            // PDH_FMT_NOCAP100: above 100% is what it does beyond what it is made for.
            let ok = PdhGetFormattedCounterValue(c, PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000), None, &mut v) == 0;
            ok.then(|| v.Anonymous.doubleValue)
        };
        if !self.all.collect() {
            return None;
        }
        mhz(value(self.share)?, value(self.made_for)?)
    }
}

/// The parts of the graphics cards (3D, copying, video and so on), and how much each program keeps them busy.
pub(super) struct Engines {
    all: Counters,
    busy: PDH_HCOUNTER,
    /// Where Windows writes them: some hundred programs times parts.
    room: Vec<u64>,
}

impl Engines {
    /// Takes up to a third of a second the first time.
    pub(super) fn open() -> Option<Engines> {
        let all = Counters::open()?;
        let busy = all.add(w!(r"\GPU Engine(*)\Utilization Percentage"))?;
        Some(Engines { all, busy, room: Vec::new() })
    }

    /// Since the last time it was asked; the first time there is nothing to compare with.
    pub(super) fn each(&mut self) -> Option<Vec<(String, f64)>> {
        if !self.all.collect() {
            return None;
        }
        let (mut bytes, mut count) = (0, 0);
        unsafe {
            // Only says how much room it takes.
            PdhGetFormattedCounterArrayW(self.busy, PDH_FMT_DOUBLE, &mut bytes, &mut count, None);
            self.room.resize((bytes as usize).div_ceil(8), 0);
            let first = self.room.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if bytes == 0 || PdhGetFormattedCounterArrayW(self.busy, PDH_FMT_DOUBLE, &mut bytes, &mut count, Some(first)) != 0 {
                return None;
            }
            let items = std::slice::from_raw_parts(first, count as usize);
            // 0 and 1: a value, and a new one. A program that has just come has none yet.
            Some(items.iter().filter(|i| i.FmtValue.CStatus <= 1).filter_map(|i| Some((i.szName.to_string().ok()?, i.FmtValue.Anonymous.doubleValue))).collect())
        }
    }
}

/// How busy the busiest part of any graphics card is, which is what Task Manager says of a card: what all programs make of a part
/// is added up. Each is a name like "pid_4_luid_0x0_0x124AD_phys_0_eng_0_engtype_3D" and percent. None without a card. Pure.
fn busiest(each: impl Iterator<Item = (String, f64)>) -> Option<f32> {
    let mut parts: HashMap<String, f64> = HashMap::new();
    for (name, percent) in each {
        if let Some(at) = name.find("luid_") {
            *parts.entry(name[at..].to_string()).or_default() += percent;
        }
    }
    parts.into_values().reduce(f64::max).map(|p| (p / 100.0).clamp(0.0, 1.0) as f32)
}

/// `share` percent of the speed it is made for. Pure.
fn mhz(share: f64, made_for: f64) -> Option<u32> {
    let v = share / 100.0 * made_for;
    (v.is_finite() && v >= 1.0).then_some(v.round() as u32)
}

/// The card in a counter's name, by its number: another one each time Windows starts. Pure.
fn luid(part: &str) -> Option<(u32, u32)> {
    let mut halves = part.split_once("luid_")?.1.split('_');
    let hex = |s: &str| u32::from_str_radix(s.strip_prefix("0x")?, 16).ok();
    Some((hex(halves.next()?)?, hex(halves.next()?)?))
}

/// A card's name, and what it is called by Plug and Play, which stays the same. Windows knows both: the card itself is not
/// opened, so one that sleeps is not woken. None: a card that is only made of software.
fn card((high, low): (u32, u32)) -> Option<Device> {
    let mut name = DISPLAYCONFIG_ADAPTER_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME;
    name.header.size = std::mem::size_of_val(&name) as u32;
    name.header.adapterId = LUID { HighPart: high as i32, LowPart: low };
    unsafe {
        if DisplayConfigGetDeviceInfo(&mut name.header) != 0 {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut kind = Default::default();
        let mut n = std::mem::size_of_val(&buf) as u32;
        let path = PCWSTR(name.adapterDevicePath.as_ptr());
        if CM_Get_Device_Interface_PropertyW(path, &DEVPKEY_Device_InstanceId, &mut kind, Some(buf.as_mut_ptr().cast()), &mut n, 0) != CR_SUCCESS {
            return None;
        }
        let id = crate::util::from_wide(&buf);
        let mut dev = 0;
        if id.is_empty() || CM_Locate_DevNodeW(&mut dev, PCWSTR(buf.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return None;
        }
        n = std::mem::size_of_val(&buf) as u32;
        if CM_Get_DevNode_PropertyW(dev, &DEVPKEY_Device_DeviceDesc, &mut kind, Some(buf.as_mut_ptr().cast()), &mut n, 0) != CR_SUCCESS {
            return None;
        }
        Some(Device { id, name: crate::util::from_wide(&buf) })
    }
}

/// How busy each card is, and the busiest. Pure.
fn graphics(l: &mut Load, each: Vec<(String, f64)>, mut identify: impl FnMut((u32, u32)) -> Option<Device>) {
    let mut groups = HashMap::<_, Vec<_>>::new();
    for (part, value) in each {
        if let Some(key) = luid(&part) {
            groups.entry(key).or_default().push((part, value));
        }
    }
    for (key, parts) in groups {
        let Some(v) = busiest(parts.into_iter()) else { continue };
        l.gpu = Some(l.gpu.unwrap_or_default().max(v));
        if let Some(d) = identify(key) {
            l.cards.push((d, v));
        }
    }
    l.cards.sort_by(|a, b| a.0.id.cmp(&b.0.id));
}

/// What an adapter has taken in and sent so far.
struct Traffic {
    device: Device,
    hardware: bool,
    down: u64,
    up: u64,
}

/// The adapters that are connected, a VPN's and a virtual switch's too.
fn traffic() -> Option<Vec<Traffic>> {
    unsafe {
        let mut t: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        GetIfTable2(&mut t).ok().ok()?;
        let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
        let out = rows.iter()
            // Bit 0: hardware. Bit 1: a filter on another one, with the same bytes. 24 is the PC talking to itself.
            .filter(|r| r.OperStatus == IfOperStatusUp && r.Type != 24 && r.InterfaceAndOperStatusFlags._bitfield & 2 == 0)
            .map(|r| Traffic {
                device: Device { id: format!("{:?}", r.InterfaceGuid), name: crate::util::from_wide(&r.Alias) },
                hardware: r.InterfaceAndOperStatusFlags._bitfield & 1 != 0,
                down: r.InOctets,
                up: r.OutOctets,
            })
            // Windows hides its own helpers ("Local Area Connection* 7") by the star.
            .filter(|t| !t.device.name.contains('*'))
            .collect();
        FreeMibTable(t as *const _);
        Some(out)
    }
}

/// The bytes a second of each adapter, and of all that are hardware. One that has just come has no rate yet, however much it
/// has counted. Pure.
fn rates(l: &mut Load, now: &[Traffic], before: &[Traffic], seconds: f64) {
    for a in now {
        let rate = |n: u64, b: u64| (n.saturating_sub(b) as f64 / seconds.max(0.001)) as u64;
        let (down, up) = before.iter().find(|b| b.device.id == a.device.id)
            .map(|b| (rate(a.down, b.down), rate(a.up, b.up))).unwrap_or_default();
        if a.hardware {
            l.down = l.down.saturating_add(down);
            l.up = l.up.saturating_add(up);
        }
        l.adapters.push((a.device.clone(), (down, up)));
    }
}

/// The drives inside the PC.
pub fn disks() -> Vec<Disk> {
    const FIXED: u32 = 3;
    drives(FIXED)
}

/// Sticks and cards that can be taken out.
fn sticks() -> Vec<Disk> {
    const REMOVABLE: u32 = 2;
    drives(REMOVABLE)
}

fn drives(kind: u32) -> Vec<Disk> {
    let have = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| have & 1 << i != 0)
        .filter_map(|i| {
            let letter = (b'A' + i) as char;
            let root = HSTRING::from(format!("{letter}:\\"));
            let (mut free, mut total) = (0u64, 0u64);
            unsafe {
                if GetDriveTypeW(&root) != kind {
                    return None;
                }
                GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None).ok()?;
            }
            let mut buf = [0u16; 64];
            let volume = unsafe { GetVolumeNameForVolumeMountPointW(&root, &mut buf) }.map(|_| crate::util::from_wide(&buf)).unwrap_or_default();
            (total > 0).then_some(Disk { letter, free, total, volume })
        })
        .collect()
}

impl Meter {
    pub fn read(&mut self, want: Want) -> Load {
        let mut l = Load::default();
        if !want.speed {
            self.speed = None;
        } else {
            if self.speed.is_none() {
                self.speed = Speed::open();
            }
            l.mhz = self.speed.as_ref().and_then(Speed::read);
        }
        if !want.gpu {
            self.engines = None;
        } else {
            if self.engines.is_none() {
                self.engines = Engines::open();
            }
            if let Some(each) = self.engines.as_mut().and_then(Engines::each) {
                graphics(&mut l, each, |key| self.names.entry(key).or_insert_with(|| card(key)).clone());
            }
        }
        if want.disks && self.disks.as_ref().is_none_or(|d| d.1.elapsed() >= DISKS_FOR) {
            self.disks = Some(([self::disks(), sticks()], Instant::now()));
        }
        [l.disks, l.sticks] = self.disks.as_ref().map(|d| d.0.clone()).unwrap_or_default();
        if let Some(now) = cpu_times() {
            l.cpu = self.cpu.map(|b| busy(b, now)).unwrap_or(0.0);
            self.cpu = Some(now);
        }
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
            l.memory_total = m.ullTotalPhys;
            l.memory_used = m.ullTotalPhys.saturating_sub(m.ullAvailPhys);
            l.memory = l.memory_used as f32 / m.ullTotalPhys.max(1) as f32;
        }
        if !want.net {
            // Not compared with a reading of long ago, once it is wanted again.
            self.net = None;
        } else if let Some(rows) = traffic() {
            let now = Instant::now();
            if let Some((old, at)) = &self.net {
                rates(&mut l, &rows, old, now.duration_since(*at).as_secs_f64());
            }
            self.net = Some((rows, now));
        }
        l
    }
}

/// "3.2 GB", "640 KB". Pure.
pub fn size(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 || v >= 99.5 { format!("{v:.0} {}", UNITS[u]) } else { format!("{v:.1} {}", UNITS[u]) }
}

/// "3.42 GHz", as Task Manager says it. Pure.
pub fn ghz(mhz: u32) -> String {
    format!("{:.2} GHz", mhz as f64 / 1000.0)
}

/// A speed short enough for the bar, from bytes a second: "3.2M", or in bits "25.6Mb". Pure.
pub fn speed(b: u64, bits: bool) -> String {
    if bits {
        let (n, prefix) = of_bits(b);
        return format!("{n}{prefix}b");
    }
    if b < 1024 {
        return "0K".into();
    }
    let s = size(b);
    s.trim_end_matches('B').replace(' ', "")
}

/// The same in full: "3.2 MB/s", "25.6 Mbit/s". Pure.
pub fn speed_in_full(b: u64, bits: bool) -> String {
    if !bits {
        return format!("{}/s", size(b));
    }
    let (n, prefix) = of_bits(b);
    format!("{n} {prefix}bit/s")
}

/// Bits go in thousands, as internet plans do.
fn of_bits(bytes: u64) -> (String, &'static str) {
    const PREFIXES: [&str; 4] = ["K", "M", "G", "T"];
    let (mut v, mut u) = (bytes as f64 * 8.0 / 1000.0, 0);
    while v >= 999.5 && u < PREFIXES.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    (if u == 0 || v >= 99.95 { format!("{v:.0}") } else { format!("{v:.1}") }, PREFIXES[u])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_is_what_is_not_idle() {
        assert_eq!(busy((100, 200), (150, 300)), 0.5);
        assert_eq!(busy((100, 200), (100, 200)), 0.0, "read twice at once");
        assert_eq!(busy((0, 0), (0, 10)), 1.0);
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!((size(0), size(640 << 10), size(3435973836)), ("0 B".into(), "640 KB".into(), "3.2 GB".into()));
        assert_eq!((speed(100, false), speed(3 << 20, false)), ("0K".into(), "3.0M".into()));
        assert_eq!(size(1000 << 20), "1.0 GB", "never four digits");
    }

    #[test]
    fn a_network_can_be_told_in_bits() {
        assert_eq!([0, 100, 3_200_000, 124_990_000, 125_000_000].map(|b| speed(b, true)), ["0Kb", "1Kb", "25.6Mb", "1.0Gb", "1.0Gb"]);
        assert_eq!((speed_in_full(3_200_000, true), speed_in_full(3 << 20, false)), ("25.6 Mbit/s".into(), "3.0 MB/s".into()));
    }

    #[test]
    fn a_card_is_known_by_what_stays() {
        assert_eq!(luid("pid_4_luid_0x0_0x000124AD_phys_0_eng_0_engtype_3D"), Some((0, 0x124ad)));
        assert_eq!((luid("pid_4"), luid("luid_0x0"), luid("luid_x_y_")), (None, None, None));
        let named = |k: (u32, u32)| (k.1 != 9).then(|| Device { id: format!("PCI{}", k.1), name: "Card".into() });
        let part = |card: u32, p: f64| (format!("pid_4_luid_0x0_0x{card}_phys_0_eng_0_engtype_3D"), p);
        let mut l = Load::default();
        graphics(&mut l, vec![part(2, 30.0), part(1, 10.0), part(9, 50.0), part(1, 5.0)], named);
        assert_eq!(l.gpu, Some(0.5), "the busiest, also one without a name");
        assert_eq!(l.cards.iter().map(|c| (c.0.id.as_str(), c.1)).collect::<Vec<_>>(), [("PCI1", 0.15), ("PCI2", 0.3)]);
        let auto = l.clone();
        l.choose("PCI7", "");
        assert_eq!(l, auto, "not there: as it comes");
        l.choose("PCI1", "");
        assert_eq!((l.gpu, l.card.map(|c| c.id)), (Some(0.15), Some("PCI1".into())));
    }

    #[test]
    fn adapters_are_compared_with_themselves() {
        let t = |id: &str, hardware, down, up| Traffic { device: Device { id: id.into(), name: id.into() }, hardware, down, up };
        let before = [t("wifi", true, 1000, 100), t("vpn", false, 500, 50)];
        // The cable has just been put in, with gigabytes on its count; the VPN's bytes went through the Wi-Fi too.
        let now = [t("wifi", true, 3000, 300), t("vpn", false, 1500, 50), t("cable", true, 9 << 30, 9 << 30)];
        let mut l = Load::default();
        rates(&mut l, &now, &before, 2.0);
        assert_eq!((l.down, l.up), (1000, 100));
        l.choose("", "vpn");
        assert_eq!((l.down, l.up), (500, 0));
        let mut l = Load::default();
        rates(&mut l, &[t("wifi", true, 10, 10)], &before, 2.0);
        assert_eq!((l.down, l.up), (0, 0), "counted anew");
    }

    #[test]
    fn a_drive_or_the_fullest_one() {
        let d = |letter: char, free| Disk { letter, volume: format!("vol-{letter}"), free, total: 100 };
        let l = Load { disks: vec![d('C', 50), d('D', 10)], sticks: vec![d('E', 1)], ..Default::default() };
        let of = |v: &str| l.disk(v).map(|d| d.letter);
        assert_eq!([of(""), of("vol-C"), of("vol-E"), of("unplugged")], [Some('D'), Some('C'), Some('E'), Some('D')]);
        assert!(Load::default().disk("vol-C").is_none());
    }

    #[test]
    fn the_speed_goes_beyond_what_it_is_made_for() {
        assert_eq!((mhz(147.6, 2000.0), mhz(20.0, 3400.0)), (Some(2952), Some(680)));
        assert_eq!([mhz(0.0, 2000.0), mhz(100.0, 0.0), mhz(f64::NAN, 2000.0)], [None; 3], "not known");
        assert_eq!([ghz(2952), ghz(680), ghz(5000)], ["2.95 GHz", "0.68 GHz", "5.00 GHz"]);
    }

    #[test]
    fn a_graphics_card_is_as_busy_as_its_busiest_part() {
        let of = |v: &[(&str, f64)]| busiest(v.iter().map(|(n, p)| (n.to_string(), *p)));
        let (draws, video) = ("luid_0x0_0x1_phys_0_eng_0_engtype_3D", "luid_0x0_0x1_phys_0_eng_5_engtype_Video Decode");
        let other = "luid_0x0_0x2_phys_0_eng_0_engtype_3D";
        let by = |pid: u32, part: &str| format!("pid_{pid}_{part}");
        assert_eq!(of(&[(&by(4, draws), 20.0), (&by(12, draws), 30.0), (&by(12, video), 40.0)]), Some(0.5), "programs add up, parts do not");
        assert_eq!(of(&[(&by(4, draws), 20.0), (&by(4, other), 30.0)]), Some(0.3), "nor do cards");
        assert_eq!(of(&[(&by(4, draws), 80.0), (&by(12, draws), 30.0)]), Some(1.0));
        assert_eq!((of(&[(&by(4, draws), 0.0)]), of(&[])), (Some(0.0), None), "idle is not the same as none");
    }

    #[test]
    fn free_is_what_is_not_used() {
        let l = Load { memory_used: 10 << 30, memory_total: 16 << 30, ..Default::default() };
        assert_eq!(size(l.memory_free()), "6.0 GB");
        assert_eq!(Load { memory_used: 2, memory_total: 1, ..Default::default() }.memory_free(), 0);
    }

    /// The processor's speed, the graphics card and the free memory, from Windows and in its own words, for a comparison by hand:
    /// `cargo test --bin hull readings -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn readings() {
        let mut m = Meter::default();
        let t = Instant::now();
        let want = Want { speed: true, gpu: true, ..Default::default() };
        m.read(want);
        println!("first reading {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        for _ in 0..10 {
            std::thread::sleep(Duration::from_secs(1));
            let t = Instant::now();
            let l = m.read(want);
            println!("{} graphics {:?} {} MB free, {:.2} ms", l.mhz.map(ghz).unwrap_or("not known".into()), l.gpu, l.memory_free() >> 20, t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    #[test]
    fn a_reading_makes_sense() {
        let mut m = Meter::default();
        let want = Want { net: true, disks: true, ..Default::default() };
        m.read(want);
        let l = m.read(want);
        assert!(l.mhz.is_none() && m.speed.is_none(), "not asked");
        assert!(l.gpu.is_none() && m.engines.is_none(), "not asked");
        assert!(!l.disks.is_empty());
        assert!((0.0..=1.0).contains(&l.cpu) && l.memory > 0.0 && l.memory <= 1.0);
        assert!(l.memory_used <= l.memory_total);
    }
}
