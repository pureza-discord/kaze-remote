//! Telemetria real de energia & bateria do notebook via Win32 `GetSystemPowerStatus`.

use serde::{Deserialize, Serialize};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatteryStatus {
    pub has_battery: bool,
    pub percent: Option<u8>,
    pub ac_online: bool,
    pub charging: bool,
    pub battery_saver: bool,
    pub low_battery_alert: bool,
}

pub fn read_battery_status() -> BatteryStatus {
    unsafe {
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_err() {
            return BatteryStatus {
                has_battery: false,
                percent: None,
                ac_online: true,
                charging: false,
                battery_saver: false,
                low_battery_alert: false,
            };
        }
        let no_battery = (sps.BatteryFlag & 128) != 0 || sps.BatteryLifePercent == 255;
        let percent = if no_battery {
            None
        } else {
            Some(sps.BatteryLifePercent.min(100))
        };
        let ac_online = sps.ACLineStatus == 1;
        let charging = (sps.BatteryFlag & 8) != 0;
        let battery_saver = sps.SystemStatusFlag == 1;
        let low_battery_alert = !ac_online && percent.is_some_and(|p| p <= 15);
        BatteryStatus {
            has_battery: !no_battery,
            percent,
            ac_online,
            charging,
            battery_saver,
            low_battery_alert,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_status_reads_safely() {
        let st = read_battery_status();
        if let Some(p) = st.percent {
            assert!(p <= 100);
        }
    }
}
