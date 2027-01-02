//! Which programs keep the processor and the graphics card busy and have the memory, and the end of one that is asked for.
//!
//! Windows hands out everything about all processes in one go (`NtQuerySystemInformation`), which takes a few milliseconds;
//! processes of one program count as one. Only read while the page with them shows one of its lists (see `ui::extras`).

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::util;

/// A process as it stands.
#[derive(Clone, Debug, Default, PartialEq)]
struct Process {
    id: u32,
    /// When it began: another process may get the number of one that ended.
    born: i64,
    session: u32,
    /// What it had of the processor so far, in 100 ns.
    time: u64,
    /// Memory no other process shares, which is what Task Manager counts.
    memory: u64,
    name: String,
}

/// A program, all its processes together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Program {
    /// Its file, or its name alone where Windows does not say where that is.
    pub path: String,
    pub name: String,
    /// What the shell has its picture under.
    pub picture: String,
    /// Parts of the whole processor and of the busiest part of a graphics card, 0 to 1, and bytes.
    pub cpu: f64,
    pub gpu: f64,
    pub memory: u64,
    /// It may be ended: the user's own, not Hull, and nothing Windows needs.
    pub ends: bool,
}

/// How many of a list show.
pub const MOST: usize = 5;

/// The programs that use the most of each: processor, graphics card, memory.
pub type Lists = [Vec<Program>; 3];

/// The processes in what Windows wrote: one after the other, each saying where the next begins. `at`: where the whole lies in
/// memory, for their names lie in it too. Pure.
fn processes(b: &[u8], at: usize) -> Vec<Process> {
    let u32_at = |i: usize| b.get(i..i + 4).map(|v| u32::from_le_bytes(v.try_into().unwrap_or_default()));
    let u64_at = |i: usize| b.get(i..i + 8).map(|v| u64::from_le_bytes(v.try_into().unwrap_or_default()));
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        // SYSTEM_PROCESS_INFORMATION of 64-bit Windows.
        let one = || {
            let (len, from) = (u32_at(i + 56)? as usize & 0xFFFF, (u64_at(i + 64)? as usize).wrapping_sub(at));
            let name: Vec<u16> = b.get(from..from.checked_add(len)?).unwrap_or_default().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            Some(Process { memory: u64_at(i + 8)?, born: u64_at(i + 32)? as i64, time: u64_at(i + 40)? + u64_at(i + 48)?, id: u64_at(i + 80)? as u32, session: u32_at(i + 100)?, name: String::from_utf16_lossy(&name) })
        };
        out.extend(one());
        match u32_at(i) {
            Some(next) if next > 0 => i += next as usize,
            _ => return out,
        }
    }
}

/// All of them; `room` is kept from one reading to the next.
fn all(room: &mut Vec<u64>) -> Vec<Process> {
    windows::core::link!("ntdll.dll" "system" fn NtQuerySystemInformation(kind: i32, into: *mut core::ffi::c_void, len: u32, needs: *mut u32) -> i32);
    const PROCESSES: i32 = 5;
    const TOO_SMALL: i32 = 0xC000_0004_u32 as i32;
    for _ in 0..4 {
        let mut needs = 0;
        let r = unsafe { NtQuerySystemInformation(PROCESSES, room.as_mut_ptr() as *mut _, (room.len() * 8) as u32, &mut needs) };
        if r == TOO_SMALL {
            // Some may come until it is asked again.
            room.resize((needs as usize + (64 << 10)).div_ceil(8), 0);
            continue;
        }
        if r < 0 {
            return Vec::new();
        }
        let bytes = unsafe { std::slice::from_raw_parts(room.as_ptr() as *const u8, room.len() * 8) };
        return processes(&bytes[..(needs as usize).min(bytes.len())], room.as_ptr() as usize);
    }
    Vec::new()
}

/// How much of the graphics card each of some groups of processes has: as Task Manager says it, the part it keeps the busiest.
/// `each`: a counter's name ("pid_4_luid_0x0_0x1_phys_0_eng_0_engtype_3D") and percent. Pure.
fn graphics<K: Clone + Eq + std::hash::Hash>(each: impl Iterator<Item = (String, f64)>, of: impl Fn(u32) -> Option<K>) -> HashMap<K, f64> {
    let mut parts: HashMap<(K, String), f64> = HashMap::new();
    for (name, percent) in each {
        let Some((id, part)) = name.strip_prefix("pid_").and_then(|n| n.split_once('_')) else { continue };
        if let Some(k) = id.parse().ok().and_then(&of) {
            *parts.entry((k, part.to_string())).or_default() += percent / 100.0;
        }
    }
    let mut out: HashMap<K, f64> = HashMap::new();
    for ((k, _), v) in parts {
        let best = out.entry(k).or_default();
        *best = best.max(v.min(1.0));
    }
    out
}

/// The order of a list: as it was `before`, but for one that has clearly more than the one above it (a fifth more, and `floor`
/// beyond that). So two that are about the same do not change places every other second. Pure.
pub fn order(before: &[String], now: &[(String, f64)], floor: f64) -> Vec<String> {
    let value = |k: &String| now.iter().find(|n| n.0 == *k).map_or(0.0, |n| n.1);
    let mut list: Vec<String> = before.iter().filter(|k| now.iter().any(|n| n.0 == **k)).cloned().collect();
    let mut new: Vec<&(String, f64)> = now.iter().filter(|n| !before.contains(&n.0)).collect();
    new.sort_by(|a, b| b.1.total_cmp(&a.1));
    list.extend(new.into_iter().map(|n| n.0.clone()));
    for i in 1..list.len() {
        let mut j = i;
        while j > 0 && value(&list[j]) > value(&list[j - 1]) * 1.2 + floor {
            list.swap(j, j - 1);
            j -= 1;
        }
    }
    list.truncate(MOST);
    list
}

/// Whether ending it may be offered: a program of the user's own session that lies somewhere known, is no part of Hull (`own`:
/// its program) and none of Windows (`windows`: its folder). Pure.
fn may_end(path: &str, mine: bool, own: &str, windows: &str) -> bool {
    let folder = |p: &str| p.rsplit_once('\\').map(|f| f.0.to_lowercase() + "\\").unwrap_or_default();
    let p = path.to_lowercase();
    mine && p.contains(":\\") && !own.is_empty() && !windows.is_empty() && folder(path) != folder(own) && !p.starts_with(&(windows.trim_end_matches('\\').to_lowercase() + "\\"))
}

fn windows_folder() -> String {
    let mut b = [0u16; 260];
    let n = unsafe { windows::Win32::System::SystemInformation::GetWindowsDirectoryW(Some(&mut b)) } as usize;
    util::from_wide(&b[..n.min(b.len())])
}

fn own_program() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The session this runs in: another one is another user's, or that of Windows' services.
fn own_session(all: &[Process]) -> Option<u32> {
    all.iter().find(|p| p.id == std::process::id()).map(|p| p.session)
}

/// Compares each reading with the one before, and keeps the lists' order.
#[derive(Default)]
pub struct Programs {
    room: Vec<u64>,
    /// When it was last read, and what each process had of the processor then.
    before: Option<(Instant, HashMap<(u32, i64), u64>)>,
    /// Which program a process is of.
    paths: HashMap<(u32, i64), String>,
    /// What a program goes by, and its picture.
    names: HashMap<String, (String, String)>,
    engines: Option<super::load::Engines>,
    lists: [Vec<String>; 3],
}

impl Programs {
    /// The programs that use the most since the last reading (the first time: of the memory alone). The graphics card's counters
    /// are only open while `gpu`. A worker.
    pub fn read(&mut self, gpu: bool) -> Lists {
        // The counters first: opening them takes a while, and the time it takes is no program's.
        let engines = if gpu {
            if self.engines.is_none() {
                self.engines = super::load::Engines::open();
            }
            self.engines.as_mut().and_then(|e| e.each()).unwrap_or_default()
        } else {
            self.engines = None;
            Vec::new()
        };
        let now = Instant::now();
        // 0 is not a program but the time nobody wants.
        let all: Vec<Process> = all(&mut self.room).into_iter().filter(|p| p.id != 0).collect();
        let there: HashSet<(u32, i64)> = all.iter().map(|p| (p.id, p.born)).collect();
        self.paths.retain(|k, _| there.contains(k));
        for p in &all {
            self.paths.entry((p.id, p.born)).or_insert_with(|| util::process_path(p.id).unwrap_or_else(|| p.name.clone()));
        }
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        // What one that has just come had so far is all since then.
        let (since, before) = self.before.take().map_or((0.0, HashMap::new()), |(t, b)| (now.duration_since(t).as_secs_f64() * 1e7 * cores, b));
        let (mine, own, windows) = (own_session(&all), own_program(), windows_folder());
        let mut of: HashMap<&str, Program> = HashMap::new();
        let mut whose: HashMap<u32, &str> = HashMap::new();
        for p in &all {
            let Some(path) = self.paths.get(&(p.id, p.born)).filter(|n| !n.is_empty()) else { continue };
            // What Windows pressed together is the memory of others, and Task Manager leaves it out too.
            if matches!(path.as_str(), "Memory Compression" | "MemCompression") {
                continue;
            }
            whose.insert(p.id, path);
            let x = of.entry(path).or_insert_with(|| Program { path: path.clone(), ..Default::default() });
            x.memory += p.memory;
            x.ends |= may_end(path, mine == Some(p.session), &own, &windows);
            if since > 0.0 {
                x.cpu += p.time.saturating_sub(before.get(&(p.id, p.born)).copied().unwrap_or(0)) as f64 / since;
            }
        }
        for (path, v) in graphics(engines.into_iter(), |id| whose.get(&id).copied()) {
            if let Some(x) = of.get_mut(path) {
                x.gpu = v;
            }
        }
        self.before = Some((now, all.iter().map(|p| ((p.id, p.born), p.time)).collect()));
        // Half a percent, and 20 MB.
        let what: [(fn(&Program) -> f64, f64); 3] = [(|p| p.cpu, 0.005), (|p| p.gpu, 0.005), (|p| p.memory as f64, (20u64 << 20) as f64)];
        let mut lists = Lists::default();
        for (i, (value, floor)) in what.into_iter().enumerate() {
            // Nobody uses next to nothing the most.
            let some: Vec<(String, f64)> = of.values().map(|p| (p.path.clone(), value(p))).filter(|p| p.1 > 0.0005).collect();
            self.lists[i] = order(&self.lists[i], &some, floor);
            lists[i] = self.lists[i].iter().filter_map(|k| of.get(k.as_str()).cloned()).collect();
        }
        // Only those that show are asked for their name, each once.
        for p in lists.iter_mut().flatten() {
            let id = all.iter().find(|x| self.paths.get(&(x.id, x.born)) == Some(&p.path)).map_or(0, |x| x.id);
            (p.name, p.picture) = self.names.entry(p.path.clone()).or_insert_with(|| named(id, &p.path)).clone();
        }
        lists
    }
}

/// What a program goes by and what its picture is under.
fn named(id: u32, path: &str) -> (String, String) {
    if !path.contains('\\') {
        return (path.trim_end_matches(".exe").to_string(), String::new());
    }
    (super::mixer::program_name(path), super::tasks::program_picture_source(id, path))
}

/// Ends a program, all its processes of this session, at once; what it has not saved is lost. Whether that may be is looked at
/// again. The error is for the user.
pub fn end(path: &str) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess};
    let all = all(&mut Vec::new());
    let mine = own_session(&all);
    if !may_end(path, mine.is_some(), &own_program(), &windows_folder()) {
        return Err("Windows needs that one".into());
    }
    let file = util::file_name(path);
    let (mut ended, mut kept) = (0, 0);
    for p in all.iter().filter(|p| Some(p.session) == mine && p.name.eq_ignore_ascii_case(file)) {
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, p.id) else {
                // Another program may have the same file name.
                kept += util::process_path(p.id).is_some_and(|q| q.eq_ignore_ascii_case(path)) as u32;
                continue;
            };
            // The path of the very process that was opened: its number may have gone to another one meanwhile.
            let mut b = [0u16; 1024];
            let mut n = b.len() as u32;
            let it = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(b.as_mut_ptr()), &mut n).is_ok() && util::from_wide(&b[..n as usize]).eq_ignore_ascii_case(path);
            if it {
                if TerminateProcess(h, 1).is_ok() { ended += 1 } else { kept += 1 }
            }
            let _ = CloseHandle(h);
        }
    }
    // One process of many may end as the others go, and not let itself be ended then.
    if ended == 0 && kept > 0 { Err("Windows does not let Hull end it (it may run as administrator)".into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Windows writes of some processes, as if it lay at 0x1000.
    fn written(all: &[(u32, &str, u64, u64)]) -> Vec<u8> {
        let mut b: Vec<u8> = Vec::new();
        for (i, (id, name, time, memory)) in all.iter().enumerate() {
            let from = b.len();
            b.resize(from + 256, 0);
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut put = |at: usize, v: &[u8]| b[from + at..from + at + v.len()].copy_from_slice(v);
            put(8, &memory.to_le_bytes());
            put(32, &7u64.to_le_bytes());
            put(40, &(time / 2).to_le_bytes());
            put(48, &(time - time / 2).to_le_bytes());
            put(56, &(name.len() as u16).to_le_bytes());
            put(64, &(0x1000 + from as u64 + 256).to_le_bytes());
            put(80, &(*id as u64).to_le_bytes());
            put(100, &3u32.to_le_bytes());
            b.extend(name);
            b.resize(b.len().next_multiple_of(8), 0);
            let next = if i + 1 < all.len() { (b.len() - from) as u32 } else { 0 };
            b[from..from + 4].copy_from_slice(&next.to_le_bytes());
        }
        b
    }

    #[test]
    fn what_windows_writes_is_read() {
        let b = written(&[(0, "", 5, 0), (812, "brave.exe", 101, 4096), (4, "Größe.exe", 1, 2)]);
        let v = processes(&b, 0x1000);
        assert_eq!(v.iter().map(|p| (p.id, p.name.as_str(), p.time, p.memory, p.born, p.session)).collect::<Vec<_>>(), [(0, "", 5, 0, 7, 3), (812, "brave.exe", 101, 4096, 7, 3), (4, "Größe.exe", 1, 2, 7, 3)]);
        // Cut off anywhere, or nothing at all: no harm.
        for n in 0..b.len() {
            assert!(processes(&b[..n], 0x1000).len() <= 3);
        }
        assert!(processes(&b, 0x9000_0000).iter().all(|p| p.name.is_empty()), "names that lie elsewhere");
    }

    #[test]
    fn a_list_changes_when_the_difference_is_clear() {
        let keys = |v: &[&str]| v.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let of = |before: &[&str], now: &[(&str, f64)]| order(&keys(before), &now.iter().map(|n| (n.0.to_string(), n.1)).collect::<Vec<_>>(), 0.005);
        // At first by how much each has.
        assert_eq!(of(&[], &[("a", 0.1), ("b", 0.3), ("c", 0.2)]), ["b", "c", "a"]);
        // A little more is no reason to change places; clearly more is, past as many as it takes.
        assert_eq!(of(&["b", "c", "a"], &[("a", 0.1), ("b", 0.20), ("c", 0.22)]), ["b", "c", "a"]);
        assert_eq!(of(&["b", "c", "a"], &[("a", 0.9), ("b", 0.20), ("c", 0.22)]), ["a", "b", "c"]);
        // Next to nothing twice over is still next to nothing.
        assert_eq!(of(&["a", "b"], &[("a", 0.001), ("b", 0.004)]), ["a", "b"]);
        // One that ended goes, one that came has its place, and five show.
        assert_eq!(of(&["a", "b"], &[("b", 0.1), ("c", 0.5)]), ["c", "b"]);
        assert_eq!(of(&[], &[("a", 0.1), ("b", 0.2), ("c", 0.3), ("d", 0.4), ("e", 0.5), ("f", 0.6)]), ["f", "e", "d", "c", "b"]);
    }

    #[test]
    fn a_program_has_what_all_its_processes_have_of_the_graphics_card() {
        let (draws, video) = ("luid_0x0_0x1_phys_0_eng_0_engtype_3D", "luid_0x0_0x1_phys_0_eng_5_engtype_VideoDecode");
        let each = [(4, draws, 10.0), (5, draws, 15.0), (5, video, 20.0), (6, draws, 80.0), (7, draws, 50.0)].map(|(id, part, v)| (format!("pid_{id}_{part}"), v));
        // 4 and 5 are of one program, 7 is nobody's.
        let v = graphics(each.into_iter().chain([("_Total".to_string(), 99.0)]), |id| match id {
            4 | 5 => Some("a"),
            6 => Some("b"),
            _ => None,
        });
        assert_eq!((v.len(), (v["a"] * 100.0).round(), (v["b"] * 100.0).round()), (2, 25.0, 80.0));
    }

    #[test]
    fn what_windows_or_hull_needs_is_not_ended() {
        let of = |path: &str, mine| may_end(path, mine, r"C:\Apps\Hull\hull.exe", r"C:\WINDOWS");
        assert!(of(r"C:\Program Files\Brave\brave.exe", true) && of(r"D:\Windows games\chess.exe", true));
        assert!(!of(r"C:\Program Files\Brave\brave.exe", false), "another user's, or a service");
        for p in [r"C:\Apps\Hull\hull.exe", r"c:\apps\hull\HULL.com", r"C:\Windows\explorer.exe", r"c:\windows\System32\svchost.exe", "System", "Registry", "csrss.exe", ""] {
            assert!(!of(p, true), "{p}");
        }
        // Without knowing what Hull and Windows are nothing is.
        assert!(!may_end(r"C:\a\b.exe", true, "", r"C:\WINDOWS") && !may_end(r"C:\a\b.exe", true, r"C:\h\hull.exe", ""));
        // This program is Hull here.
        assert!(end(&own_program()).is_err() && end(r"C:\Windows\explorer.exe").is_err() && end("System").is_err());
    }

    #[test]
    fn a_reading_makes_sense() {
        let mut p = Programs::default();
        let first = p.read(false);
        assert!(first[0].is_empty() && first[1].is_empty(), "nothing to compare with yet");
        let mut x = 1u64;
        let t = Instant::now();
        while t.elapsed().as_millis() < 120 {
            x = x.wrapping_mul(31).wrapping_add(7);
        }
        std::hint::black_box(x);
        let l = p.read(false);
        assert!(!l[0].is_empty() && l[2].len() == MOST && p.engines.is_none());
        assert!(l[2].iter().all(|m| m.memory > 1 << 20 && !m.name.is_empty()), "{:?}", l[2]);
        assert!(l[0].iter().map(|c| c.cpu).sum::<f64>() <= 1.05);
    }

    /// The lists for a comparison by hand: `cargo test --bin hull the_programs_that_use_the_most -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_programs_that_use_the_most() {
        let mut p = Programs::default();
        p.read(true);
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let t = Instant::now();
            let l = p.read(true);
            println!("{:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            for (k, v) in ["cpu", "gpu", "memory"].iter().zip(&l) {
                println!("  {k}: {}", v.iter().map(|p| format!("{} {:.1}% {:.1}% {}{}", p.name, p.cpu * 100.0, p.gpu * 100.0, super::super::load::size(p.memory), if p.ends { "" } else { " (stays)" })).collect::<Vec<_>>().join(", "));
            }
        }
    }
}
