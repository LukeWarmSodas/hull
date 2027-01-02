//! How busy the PC is: processor, graphics card, memory, disks and network. Each reading is compared with the one before, so whoever wants
//! them keeps a `Meter`. A reading takes a millisecond or two; it is made only while something shows it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Performance::{PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Disk {
    pub letter: char,
    pub free: u64,
    pub total: u64,
}

impl Load {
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
    /// The disks inside the PC, by letter.
    pub disks: Vec<Disk>,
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
    net: Option<(u64, u64, Instant)>,
    disks: Option<(Vec<Disk>, Instant)>,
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

    fn read(&mut self) -> Option<f32> {
        busiest(self.each()?.into_iter())
    }

    /// Each counter's name and percent, since the last time it was asked; the first time there is nothing to compare with.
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

/// Bytes received and sent so far, over every adapter that is a real one (a VPN's goes over it, and would count twice).
fn traffic() -> Option<(u64, u64)> {
    unsafe {
        let mut t: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        GetIfTable2(&mut t).ok().ok()?;
        let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
        let out = rows
            .iter()
            // Bit 0: hardware. Bit 1: a filter on another one, with the same bytes.
            .filter(|r| r.OperStatus == IfOperStatusUp && r.InterfaceAndOperStatusFlags._bitfield & 0b11 == 1)
            .fold((0u64, 0u64), |a, r| (a.0 + r.InOctets, a.1 + r.OutOctets));
        FreeMibTable(t as *const _);
        Some(out)
    }
}

pub fn disks() -> Vec<Disk> {
    const FIXED: u32 = 3;
    let have = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| have & 1 << i != 0)
        .filter_map(|i| {
            let letter = (b'A' + i) as char;
            let root = HSTRING::from(format!("{letter}:\\"));
            let (mut free, mut total) = (0u64, 0u64);
            unsafe {
                if GetDriveTypeW(&root) != FIXED {
                    return None;
                }
                GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None).ok()?;
            }
            (total > 0).then_some(Disk { letter, free, total })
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
            l.gpu = self.engines.as_mut().and_then(Engines::read);
        }
        if want.disks && self.disks.as_ref().is_none_or(|d| d.1.elapsed() >= DISKS_FOR) {
            self.disks = Some((self::disks(), Instant::now()));
        }
        l.disks = self.disks.as_ref().map(|d| d.0.clone()).unwrap_or_default();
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
        } else if let Some((down, up)) = traffic() {
            let now = Instant::now();
            if let Some((d, u, at)) = self.net {
                let s = now.duration_since(at).as_secs_f64().max(0.001);
                // An adapter that went took its bytes along.
                (l.down, l.up) = ((down.saturating_sub(d) as f64 / s) as u64, (up.saturating_sub(u) as f64 / s) as u64);
            }
            self.net = Some((down, up, now));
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

/// A speed in as few letters as say it: "3.2M", "640K", "0". Pure.
pub fn speed(b: u64) -> String {
    if b < 1024 {
        return "0K".into();
    }
    let s = size(b);
    s.trim_end_matches('B').replace(' ', "")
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
        assert_eq!((speed(100), speed(3355443), speed(700 << 10)), ("0K".into(), "3.2M".into(), "700K".into()));
        assert_eq!(size(1000 << 20), "1.0 GB", "never four digits");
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
