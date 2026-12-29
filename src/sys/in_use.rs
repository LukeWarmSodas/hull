//! Which programs use the microphone or the camera now, and whether the microphone is muted, as Windows tells of it: the
//! camera from Media Foundation's sensor monitor, the microphone from the sessions on each input. Nothing is asked every so
//! often: a thread of its own sleeps until one of them says something.
//!
//! Until Windows 11 25H2 the same was in the user's registry, for Windows' own privacy page. Newer ones keep that in a file
//! only Windows may read; the registry is still asked about the camera where the monitor does not start.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::*;
use windows::core::{BOOL, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Ref, implement, s, w};

use crate::util;

pub const WHERE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";

/// The names of the programs.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct InUse {
    pub mic: Vec<String>,
    pub camera: Vec<String>,
}

impl InUse {
    pub fn any(&self) -> bool {
        !self.mic.is_empty() || !self.camera.is_empty()
    }
}

struct Key(HKEY);

impl Key {
    fn open(path: &str) -> Option<Key> {
        let mut k = HKEY::default();
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_READ, &mut k) }.is_ok().then_some(Key(k))
    }

    fn below(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut buf = [0u16; 512];
        loop {
            let mut n = buf.len() as u32;
            if unsafe { RegEnumKeyExW(self.0, out.len() as u32, Some(PWSTR(buf.as_mut_ptr())), &mut n, None, None, None, None) }.is_err() {
                return out;
            }
            out.push(String::from_utf16_lossy(&buf[..n as usize]));
        }
    }

    fn time(&self, name: PCWSTR) -> Option<u64> {
        let (mut v, mut n) = (0u64, 8u32);
        unsafe { RegGetValueW(self.0, None, name, RRF_RT_REG_QWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut n)) }.is_ok().then_some(v)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// "Microsoft.WindowsCamera_8wekyb3d8bbwe" → "Windows Camera". Pure.
fn package_name(p: &str) -> String {
    let last = p.split('_').next().unwrap_or(p).rsplit('.').next().unwrap_or(p);
    let mut out = String::new();
    let mut before = ' ';
    for c in last.chars() {
        if c.is_uppercase() && before.is_lowercase() {
            out.push(' ');
        }
        out.push(c);
        before = c;
    }
    out
}

/// A program that crashed never wrote that it stopped: only those that still run count.
fn runs(path: &str) -> bool {
    use windows::Win32::System::ProcessStatus::EnumProcesses;
    let mut ids = vec![0u32; 4096];
    let mut n = 0u32;
    if unsafe { EnumProcesses(ids.as_mut_ptr(), (ids.len() * 4) as u32, &mut n) }.is_err() {
        return true;
    }
    ids[..n as usize / 4].iter().filter(|p| **p != 0).any(|p| util::process_path(*p).is_some_and(|x| x.eq_ignore_ascii_case(path)))
}

fn users_of(what: &str) -> Vec<String> {
    let root = format!("{WHERE}\\{what}");
    let on = |path: &str| Key::open(path).is_some_and(|k| k.time(w!("LastUsedTimeStart")).is_some_and(|t| t != 0) && k.time(w!("LastUsedTimeStop")) == Some(0));
    let mut out = Vec::new();
    for p in Key::open(&root).map(|k| k.below()).unwrap_or_default() {
        if p == "NonPackaged" {
            let dir = format!("{root}\\{p}");
            for x in Key::open(&dir).map(|k| k.below()).unwrap_or_default() {
                // The path, its backslashes written as #.
                let path = x.replace('#', "\\");
                if on(&format!("{dir}\\{x}")) && runs(&path) {
                    out.push(super::mixer::program_name(&path));
                }
            }
        } else if on(&format!("{root}\\{p}")) {
            out.push(package_name(&p));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The name of a process' program: a Store app's from its package, else what its file says.
fn name_of(pid: u32) -> String {
    match util::process_path(pid) {
        Some(p) => packaged(&p).unwrap_or_else(|| super::mixer::program_name(&p)),
        None => "A program".into(),
    }
}

/// "C:\\Program Files\\WindowsApps\\Microsoft.WindowsCamera_2026.1_x64__8wekyb3d8bbwe\\WindowsCamera.exe" → "Windows Camera". Pure.
fn packaged(path: &str) -> Option<String> {
    let at = path.to_lowercase().find("\\windowsapps\\")? + "\\windowsapps\\".len();
    let folder = path.get(at..)?.split('\\').next().filter(|f| f.contains('_'))?;
    Some(package_name(folder))
}

// ------------------------------------------------------------------------------------------------------------- told of it

/// What is new.
#[derive(Debug, PartialEq)]
pub enum News {
    InUse(InUse),
    /// The microphone is muted, or not (None: there is none). `pressed`: somebody changed it just now, and it is not only
    /// another microphone.
    Mic { muted: Option<bool>, pressed: bool },
}

enum Said {
    /// The processes a camera streams to.
    Cameras(Vec<u32>),
    /// A session on an input began or ended to record.
    Records,
    /// Another session, or another input.
    Inputs,
    Muted(bool),
    Registry,
}

/// To the thread that follows, for what others hear of.
static FOLLOWER: Mutex<Option<Sender<Said>>> = Mutex::new(None);

/// The registry's list changed.
pub fn registry_changed() {
    if let Some(tx) = FOLLOWER.lock().ok().and_then(|f| f.clone()) {
        let _ = tx.send(Said::Registry);
    }
}

#[implement(IMFSensorActivitiesReportCallback)]
struct Cameras(Sender<Said>);

impl IMFSensorActivitiesReportCallback_Impl for Cameras_Impl {
    fn OnActivitiesReport(&self, all: Ref<IMFSensorActivitiesReport>) -> windows::core::Result<()> {
        let mut pids = Vec::new();
        unsafe {
            let all = all.ok()?;
            for i in 0..all.GetCount()? {
                let camera = all.GetActivityReport(i)?;
                for k in 0..camera.GetProcessCount()? {
                    let p = camera.GetProcessActivity(k)?;
                    if p.GetStreamingState()?.as_bool() {
                        pids.push(p.GetProcessId()?);
                    }
                }
            }
        }
        let _ = self.0.send(Said::Cameras(pids));
        Ok(())
    }
}

/// Starts the camera's monitor. Looked up while running: Windows' N editions come without Media Foundation, and a Hull that
/// was linked to it would not start there.
fn follow_cameras(tx: Sender<Said>) -> Option<IMFSensorActivityMonitor> {
    type Create = unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT;
    type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
    unsafe {
        let start: Startup = std::mem::transmute(GetProcAddress(LoadLibraryW(w!("mfplat.dll")).ok()?, s!("MFStartup"))?);
        // Without it the monitor is refused (MF_E_PLATFORM_NOT_INITIALIZED).
        start(MF_VERSION, MFSTARTUP_LITE).ok().ok()?;
        let lib = LoadLibraryW(w!("mfsensorgroup.dll")).ok()?;
        let create: Create = std::mem::transmute(GetProcAddress(lib, s!("MFCreateSensorActivityMonitor"))?);
        let cb: IMFSensorActivitiesReportCallback = Cameras(tx).into();
        let mut p = std::ptr::null_mut();
        let made = create(cb.as_raw(), &mut p);
        let m = (!p.is_null()).then(|| IMFSensorActivityMonitor::from_raw(p));
        match m.map(|m| m.Start().map(|_| m)) {
            Some(Ok(m)) => Some(m),
            e => {
                crate::log!("the camera: made {made:?}, started {:?}", e.map(|e| e.err()));
                None
            }
        }
    }
}

/// Hears what goes on on the inputs. Called on threads of Windows' that must not wait: everything is only passed on.
#[implement(IAudioSessionEvents, IAudioSessionNotification, IAudioEndpointVolumeCallback, IMMNotificationClient)]
struct Ear(Sender<Said>);

impl Ear_Impl {
    fn say(&self, s: Said) -> windows::core::Result<()> {
        let _ = self.0.send(s);
        Ok(())
    }
}

impl IAudioSessionEvents_Impl for Ear_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, _: AudioSessionState) -> windows::core::Result<()> {
        self.say(Said::Records)
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> windows::core::Result<()> {
        self.say(Said::Inputs)
    }
}

impl IAudioSessionNotification_Impl for Ear_Impl {
    fn OnSessionCreated(&self, _: Ref<IAudioSessionControl>) -> windows::core::Result<()> {
        self.say(Said::Inputs)
    }
}

impl IAudioEndpointVolumeCallback_Impl for Ear_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        match unsafe { data.as_ref() } {
            Some(d) => self.say(Said::Muted(d.bMuted.as_bool())),
            None => Ok(()),
        }
    }
}

impl IMMNotificationClient_Impl for Ear_Impl {
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, _: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if flow == eCapture { self.say(Said::Inputs) } else { Ok(()) }
    }
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        self.say(Said::Inputs)
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

/// The inputs there are, each session on them, and the volume of the one that is used: listened to until dropped.
struct Inputs {
    ear: IAudioSessionEvents,
    managers: Vec<IAudioSessionManager2>,
    sessions: Vec<IAudioSessionControl2>,
    volume: Option<IAudioEndpointVolume>,
}

impl Inputs {
    fn open(en: &IMMDeviceEnumerator, ear: &IAudioSessionEvents) -> Inputs {
        let mut v = Inputs { ear: ear.clone(), managers: Vec::new(), sessions: Vec::new(), volume: None };
        unsafe {
            let all = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE);
            for i in 0..all.as_ref().map_or(0, |a| a.GetCount().unwrap_or(0)) {
                let Some(m) = all.as_ref().ok().and_then(|a| a.Item(i).ok()?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).ok()) else { continue };
                // Told of new ones first, so that none is missed; Windows tells only those who have asked for the list.
                if let Ok(n) = ear.cast::<IAudioSessionNotification>() {
                    let _ = m.RegisterSessionNotification(&n);
                }
                if let Ok(list) = m.GetSessionEnumerator() {
                    for k in 0..list.GetCount().unwrap_or(0) {
                        let Ok(s) = list.GetSession(k).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
                        if s.RegisterAudioSessionNotification(ear).is_ok() {
                            v.sessions.push(s);
                        }
                    }
                }
                v.managers.push(m);
            }
            v.volume = en.GetDefaultAudioEndpoint(eCapture, eCommunications).and_then(|d| d.Activate(CLSCTX_ALL, None)).ok();
            if let (Some(e), Ok(cb)) = (&v.volume, ear.cast::<IAudioEndpointVolumeCallback>()) {
                let _ = e.RegisterControlChangeNotify(&cb);
            }
        }
        v
    }

    /// The programs that record now.
    fn records(&self) -> Vec<String> {
        let on = self.sessions.iter().filter(|s| unsafe { s.GetState() }.is_ok_and(|s| s == AudioSessionStateActive));
        named(on.filter_map(|s| unsafe { s.GetProcessId() }.ok()).filter(|p| *p != 0))
    }

    fn muted(&self) -> Option<bool> {
        unsafe { self.volume.as_ref()?.GetMute().ok().map(|b| b.as_bool()) }
    }
}

impl Drop for Inputs {
    fn drop(&mut self) {
        unsafe {
            for s in &self.sessions {
                let _ = s.UnregisterAudioSessionNotification(&self.ear);
            }
            if let Ok(n) = self.ear.cast::<IAudioSessionNotification>() {
                for m in &self.managers {
                    let _ = m.UnregisterSessionNotification(&n);
                }
            }
            if let (Some(v), Ok(cb)) = (&self.volume, self.ear.cast::<IAudioEndpointVolumeCallback>()) {
                let _ = v.UnregisterControlChangeNotify(&cb);
            }
        }
    }
}

/// Their names, each once, in order.
fn named(pids: impl Iterator<Item = u32>) -> Vec<String> {
    let mut v: Vec<String> = pids.map(name_of).collect();
    v.sort();
    v.dedup();
    v
}

/// Tells of what is new for as long as `tell` says to go on (true). Its thread must have COM; it does not come back before.
pub fn follow(tell: impl Fn(News) -> bool) {
    let (tx, rx): (Sender<Said>, Receiver<Said>) = channel();
    let camera = follow_cameras(tx.clone());
    if camera.is_none() {
        crate::log!("the camera: Windows' monitor did not start; the registry is asked");
    }
    let en: Option<IMMDeviceEnumerator> = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
    let ear: IAudioSessionEvents = Ear(tx.clone()).into();
    let devices = ear.cast::<IMMNotificationClient>().ok();
    if let (Some(en), Some(d)) = (&en, &devices) {
        let _ = unsafe { en.RegisterEndpointNotificationCallback(d) };
    }
    if let Ok(mut f) = FOLLOWER.lock() {
        *f = Some(tx);
    }
    let mut inputs = en.as_ref().map(|en| Inputs::open(en, &ear));
    let mut now = InUse::default();
    let mut go_on = tell(News::Mic { muted: inputs.as_ref().and_then(Inputs::muted), pressed: false });
    let mut first = Some(Said::Registry);
    while go_on {
        let Some(said) = first.take().or_else(|| rx.recv().ok()) else { break };
        // Several things are said at once: a call begins with the camera, the microphone and its volume.
        let mut all = vec![said];
        while let Ok(s) = rx.recv_timeout(Duration::from_millis(40)) {
            all.push(s);
            if all.len() > 200 {
                break;
            }
        }
        if all.iter().any(|s| matches!(s, Said::Inputs)) {
            // The old ones let go first.
            drop(inputs.take());
            inputs = en.as_ref().map(|en| Inputs::open(en, &ear));
            go_on &= tell(News::Mic { muted: inputs.as_ref().and_then(Inputs::muted), pressed: false });
        }
        let mut is = InUse { mic: inputs.as_ref().map(Inputs::records).unwrap_or_default(), camera: now.camera.clone() };
        for s in all {
            match s {
                Said::Cameras(p) => is.camera = named(p.into_iter()),
                Said::Registry if camera.is_none() => is.camera = users_of("webcam"),
                Said::Muted(m) => go_on &= tell(News::Mic { muted: Some(m), pressed: true }),
                _ => {}
            }
        }
        if is != now {
            now = is.clone();
            go_on &= tell(News::InUse(is));
        }
    }
    if let (Some(en), Some(d)) = (&en, &devices) {
        let _ = unsafe { en.UnregisterEndpointNotificationCallback(d) };
    }
    if let Some(m) = camera {
        let _ = unsafe { m.Stop() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_have_names() {
        assert_eq!(package_name("Microsoft.WindowsCamera_8wekyb3d8bbwe"), "Windows Camera");
        assert_eq!(package_name("Zoom"), "Zoom");
        assert_eq!(package_name("MSTeams_8wekyb3d8bbwe"), "MSTeams");
        assert_eq!(packaged(r"C:\Program Files\WindowsApps\Microsoft.WindowsCamera_2026.2610.4.0_x64__8wekyb3d8bbwe\WindowsCamera.exe").as_deref(), Some("Windows Camera"));
        assert_eq!(packaged(r"C:\Program Files\Zoom\Zoom.exe"), None);
    }

    /// Listens to the microphone for a second and throws away what it hears: `cargo test in_use -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a microphone"]
    fn a_recording_is_told_of() {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            follow(|n| tx.send(n).is_ok());
        });
        let mine = named([std::process::id()].into_iter())[0].clone();
        let wait = |want: bool| {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while let Ok(n) = rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
                println!("{n:?}");
                if matches!(&n, News::InUse(u) if u.mic.contains(&mine) == want) {
                    return true;
                }
            }
            false
        };
        assert!(follow_cameras(channel().0).is_some_and(|m| unsafe { m.Stop() }.is_ok()), "the camera's monitor starts");
        let muted = rx.recv_timeout(Duration::from_secs(5));
        println!("{muted:?}");
        assert!(matches!(muted, Ok(News::Mic { pressed: false, .. })));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let client: IAudioClient = en.GetDefaultAudioEndpoint(eCapture, eCommunications).unwrap().Activate(CLSCTX_ALL, None).unwrap();
            let format = client.GetMixFormat().unwrap();
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, format, None).unwrap();
            client.Start().unwrap();
            assert!(wait(true), "it records");
            client.Stop().unwrap();
        }
        assert!(wait(false), "it is over");
    }
}
