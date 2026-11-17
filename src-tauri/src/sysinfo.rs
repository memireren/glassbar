//! CPU, memory, battery, volume and network readings for the widgets.

use serde::Serialize;
use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Serialize, Clone, Default)]
pub struct SysStats {
    pub cpu: u32,
    pub mem: u32,
    pub battery_present: bool,
    pub battery: u32,
    pub charging: bool,
    /// Speaker volume 0-100, or -1 when there is no audio device.
    pub volume: i32,
    pub muted: bool,
    /// "wifi", "ethernet" or "none" (no internet connection).
    pub net: String,
    /// Wi-Fi signal strength 0-5 (0 when not on Wi-Fi).
    pub net_bars: u32,
}

/// The default speaker's volume control. COM must be usable on the calling
/// thread; `com_init` takes care of that.
fn endpoint() -> Option<IAudioEndpointVolume> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

/// Makes COM usable on this thread. Harmless to call repeatedly.
pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// (volume 0-100, muted), or None without an audio device.
pub fn volume() -> Option<(i32, bool)> {
    let ep = endpoint()?;
    unsafe {
        let level = ep.GetMasterVolumeLevelScalar().ok()?;
        let muted = ep.GetMute().map(|m| m.as_bool()).unwrap_or(false);
        Some(((level * 100.0).round() as i32, muted))
    }
}

/// Changes the volume by `delta` percent points and returns the new state.
pub fn change_volume(delta: i32) -> Option<(i32, bool)> {
    let ep = endpoint()?;
    unsafe {
        let now = ep.GetMasterVolumeLevelScalar().ok()?;
        let next = (now + delta as f32 / 100.0).clamp(0.0, 1.0);
        let _ = ep.SetMasterVolumeLevelScalar(next, std::ptr::null());
        // Turning the volume up while muted un-mutes, as the volume keys do.
        if delta > 0 {
            let _ = ep.SetMute(false, std::ptr::null());
        }
    }
    volume()
}

pub fn toggle_mute() -> Option<(i32, bool)> {
    let ep = endpoint()?;
    unsafe {
        let muted = ep.GetMute().map(|m| m.as_bool()).unwrap_or(false);
        let _ = ep.SetMute(!muted, std::ptr::null());
    }
    volume()
}

/// ("wifi" | "ethernet" | "none", Wi-Fi bars 0-5)
pub fn network() -> (String, u32) {
    let none = ("none".to_string(), 0);
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else { return none };
    let online = profile
        .GetNetworkConnectivityLevel()
        .map(|l| l == NetworkConnectivityLevel::InternetAccess || l == NetworkConnectivityLevel::ConstrainedInternetAccess)
        .unwrap_or(false);
    if !online {
        return none;
    }
    if profile.IsWlanConnectionProfile().unwrap_or(false) {
        let bars = profile
            .GetSignalBars()
            .ok()
            .and_then(|b| b.Value().ok())
            .unwrap_or(0) as u32;
        ("wifi".to_string(), bars.min(5))
    } else {
        ("ethernet".to_string(), 0)
    }
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

#[derive(Default)]
pub struct Sampler {
    prev: Option<(u64, u64, u64)>,
    /// The speaker's volume control, kept between samples: looking it up
    /// costs several calls into the audio service.
    speaker: Option<IAudioEndpointVolume>,
    samples: u32,
    net: (String, u32),
}

impl Sampler {
    /// CPU use since the previous call, 0-100.
    fn cpu(&mut self) -> u32 {
        let (mut idle, mut kernel, mut user) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe {
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_err() {
                return 0;
            }
        }
        let now = (ft(idle), ft(kernel), ft(user));
        let pct = match self.prev {
            Some((pi, pk, pu)) => {
                let idle_d = now.0.saturating_sub(pi) as f64;
                // Kernel time already includes idle time.
                let total_d = (now.1.saturating_sub(pk) + now.2.saturating_sub(pu)) as f64;
                if total_d > 0.0 {
                    ((1.0 - idle_d / total_d) * 100.0).clamp(0.0, 100.0).round() as u32
                } else {
                    0
                }
            }
            None => 0,
        };
        self.prev = Some(now);
        pct
    }

    pub fn sample(&mut self) -> SysStats {
        let cpu = self.cpu();

        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        let mem_pct = unsafe {
            if GlobalMemoryStatusEx(&mut mem).is_ok() {
                mem.dwMemoryLoad
            } else {
                0
            }
        };

        let mut ps = SYSTEM_POWER_STATUS::default();
        let has_status = unsafe { GetSystemPowerStatus(&mut ps).is_ok() };
        // BatteryFlag 128 = no system battery, 255 = unknown.
        let battery_present = has_status
            && ps.BatteryFlag & 128 == 0
            && ps.BatteryFlag != 255
            && ps.BatteryLifePercent <= 100;

        // Look the speaker up again now and then (the default device can
        // change), and whenever reading it failed.
        if self.speaker.is_none() || self.samples % 30 == 0 {
            self.speaker = endpoint();
        }
        let vol = self.speaker.as_ref().and_then(|ep| unsafe {
            let level = ep.GetMasterVolumeLevelScalar().ok()?;
            let muted = ep.GetMute().map(|m| m.as_bool()).unwrap_or(false);
            Some(((level * 100.0).round() as i32, muted))
        });
        if vol.is_none() {
            self.speaker = None;
        }
        // The network state changes rarely: every third sample is plenty.
        if self.samples % 3 == 0 {
            self.net = network();
        }
        self.samples = self.samples.wrapping_add(1);
        let (net, net_bars) = self.net.clone();

        SysStats {
            cpu,
            mem: mem_pct,
            battery_present,
            battery: if battery_present { ps.BatteryLifePercent as u32 } else { 0 },
            charging: ps.ACLineStatus == 1,
            volume: vol.map(|v| v.0).unwrap_or(-1),
            muted: vol.map(|v| v.1).unwrap_or(false),
            net,
            net_bars,
        }
    }
}
