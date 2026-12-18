//! The machine's offset from UTC on Windows.
//!
//! The server's bot schedules and the app's day boundaries (Usage, History,
//! a machine's session status, plan limits) need the local time zone. On
//! macOS and Linux they read it from the C library or `date +%z`; Windows has
//! neither, so without this both fell back to UTC and showed (and ran) every
//! "machine time" hours off. The Win32 time-zone API answers instead, with
//! daylight saving applied for the instant asked about.

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
};

/// Seconds between 1601-01-01, where `FILETIME` counts from, and the Unix
/// epoch.
const EPOCH_GAP_SECS: u64 = 11_644_473_600;
/// `FILETIME` ticks (100 ns) in a second.
const TICKS_PER_SEC: u64 = 10_000_000;

/// Seconds east of UTC that the machine's time zone sets at `secs` (seconds
/// since the Unix epoch), daylight saving included: -18000 in Bogotá, 3600
/// in Madrid in winter. `None` when Windows can't convert that instant.
pub fn utc_offset_secs(secs: u64) -> Option<i64> {
    let utc_ticks = secs
        .checked_add(EPOCH_GAP_SECS)?
        .checked_mul(TICKS_PER_SEC)?;
    let utc_file = FILETIME {
        dwLowDateTime: utc_ticks as u32,
        dwHighDateTime: (utc_ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    let mut local_file = FILETIME::default();
    // SAFETY: every pointer is to a local above, alive for the whole call;
    // `None` asks for the machine's current time zone.
    unsafe {
        FileTimeToSystemTime(&utc_file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        SystemTimeToFileTime(&local, &mut local_file).ok()?;
    }
    let local_ticks =
        (u64::from(local_file.dwHighDateTime) << 32) | u64::from(local_file.dwLowDateTime);
    let difference = i64::try_from(local_ticks).ok()? - i64::try_from(utc_ticks).ok()?;
    Some(difference / TICKS_PER_SEC as i64)
}

#[cfg(test)]
mod tests {
    use super::utc_offset_secs;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};

    // `TIME_ZONE_ID_STANDARD` and `TIME_ZONE_ID_DAYLIGHT` (winnt.h); the
    // crate keeps them behind `Win32_System_SystemServices`, a feature only
    // this test would use.
    const STANDARD: u32 = 1;
    const DAYLIGHT: u32 = 2;

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    // A second API, read independently: the zone's bias right now. Both
    // must agree, whatever zone the machine running the test is in.
    #[test]
    fn the_offset_now_is_the_one_windows_reports_for_the_zone() {
        let mut zone = TIME_ZONE_INFORMATION::default();
        // SAFETY: `zone` is a local, alive for the call.
        let which = unsafe { GetTimeZoneInformation(&mut zone) };
        let extra = match which {
            DAYLIGHT => zone.DaylightBias,
            STANDARD => zone.StandardBias,
            _ => 0,
        };
        let expected = -i64::from(zone.Bias + extra) * 60;
        assert_eq!(utc_offset_secs(now()), Some(expected));
    }

    #[test]
    fn every_zone_is_within_a_day_and_on_a_quarter_hour() {
        let offset = utc_offset_secs(now()).expect("Windows converts the current time");
        assert!(offset.abs() <= 14 * 3600, "{offset}");
        assert_eq!(offset % (15 * 60), 0, "{offset}");
    }

    #[test]
    fn an_instant_past_what_filetime_holds_has_no_offset() {
        assert_eq!(utc_offset_secs(u64::MAX), None);
    }
}
