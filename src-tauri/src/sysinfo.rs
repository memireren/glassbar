//! CPU, memory and battery readings for the stats widget.

use serde::Serialize;
use windows::Win32::Foundation::FILETIME;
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
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

#[derive(Default)]
pub struct Sampler {
    prev: Option<(u64, u64, u64)>,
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

        SysStats {
            cpu,
            mem: mem_pct,
            battery_present,
            battery: if battery_present { ps.BatteryLifePercent as u32 } else { 0 },
            charging: ps.ACLineStatus == 1,
        }
    }
}
