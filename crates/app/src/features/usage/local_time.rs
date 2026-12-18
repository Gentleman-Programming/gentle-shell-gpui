//! The machine's offset from UTC at a given instant, for local day and clock
//! labels.
//!
//! Windows has no `date +%z`, so the Win32 time-zone API answers there; on
//! unix `localtime_r` answers per instant. Both apply the daylight-saving
//! rule in force at that instant, so a conversation spanning a switch shows
//! each message on its own clock. Callers fall back to the current offset
//! when the platform cannot tell.

/// Seconds east of UTC that the machine's time zone sets at `secs` (seconds
/// since the Unix epoch), daylight saving included. `None` when the platform
/// can't convert that instant.
#[cfg(windows)]
pub fn utc_offset_secs(secs: i64) -> Option<i64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{
        DYNAMIC_TIME_ZONE_INFORMATION, FileTimeToSystemTime, GetDynamicTimeZoneInformation,
        SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime, SystemTimeToTzSpecificLocalTimeEx,
        TIME_ZONE_ID_INVALID,
    };
    /// Seconds between 1601-01-01, where `FILETIME` counts from, and the Unix
    /// epoch.
    const EPOCH_GAP_SECS: i64 = 11_644_473_600;
    /// `FILETIME` ticks (100 ns) in a second.
    const TICKS_PER_SEC: i64 = 10_000_000;
    // Signed: timestamps before 1970 (a clock set back, an old session file)
    // are representable as long as they fall after 1601-01-01.
    let ticks = (i128::from(secs) + i128::from(EPOCH_GAP_SECS)) * i128::from(TICKS_PER_SEC);
    let utc_ticks = u64::try_from(ticks).ok()?;
    let utc_file = FILETIME {
        dwLowDateTime: utc_ticks as u32,
        dwHighDateTime: (utc_ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    let mut local_file = FILETIME::default();
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: every pointer is to a local above, alive for the whole call.
    // The Ex call applies the zone's dynamic DST rules for the instant; the
    // plain call, with the machine's active zone, is the fallback.
    unsafe {
        FileTimeToSystemTime(&utc_file, &mut utc).ok()?;
        let converted = GetDynamicTimeZoneInformation(&mut zone) != TIME_ZONE_ID_INVALID
            && SystemTimeToTzSpecificLocalTimeEx(Some(&zone), &utc, &mut local).is_ok();
        if !converted {
            SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        }
        SystemTimeToFileTime(&local, &mut local_file).ok()?;
    }
    let local_ticks =
        (u64::from(local_file.dwHighDateTime) << 32) | u64::from(local_file.dwLowDateTime);
    let difference = i64::try_from(local_ticks).ok()? - i64::try_from(utc_ticks).ok()?;
    Some(difference / TICKS_PER_SEC)
}

/// Seconds east of UTC at `secs` (seconds since the Unix epoch) from the C
/// library's zone, daylight saving applied for that instant.
#[cfg(unix)]
pub fn utc_offset_secs(secs: i64) -> Option<i64> {
    let time: libc::time_t = secs.try_into().ok()?;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `localtime_r` writes only the `tm` it is given, alive here.
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return None;
    }
    Some(tm.tm_gmtoff as i64)
}

/// The offset at Unix milliseconds `ms`; `None` where there is no source.
pub fn offset_secs_at(ms: i64) -> Option<i64> {
    #[cfg(windows)]
    {
        utc_offset_secs(ms.div_euclid(1000))
    }
    #[cfg(unix)]
    {
        utc_offset_secs(ms.div_euclid(1000))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = ms;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::offset_secs_at;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
    }

    #[test]
    fn every_zone_is_within_a_day_and_on_a_minute() {
        let offset = offset_secs_at(now_ms()).expect("the platform converts the current time");
        assert!(offset.abs() <= 14 * 3600, "{offset}");
        assert_eq!(offset % 60, 0, "{offset}");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::{offset_secs_at, utc_offset_secs};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};

    // `TIME_ZONE_ID_STANDARD` and `TIME_ZONE_ID_DAYLIGHT` (winnt.h).
    const STANDARD: u32 = 1;
    const DAYLIGHT: u32 = 2;

    fn now() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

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
        assert_eq!(offset_secs_at(now() * 1000), Some(expected));
    }

    #[test]
    fn every_zone_is_within_a_day_and_on_a_quarter_hour() {
        let offset = utc_offset_secs(now()).expect("Windows converts the current time");
        assert!(offset.abs() <= 14 * 3600, "{offset}");
        assert_eq!(offset % (15 * 60), 0, "{offset}");
    }

    #[test]
    fn an_instant_past_what_filetime_holds_has_no_offset() {
        assert_eq!(utc_offset_secs(i64::MAX), None);
        assert_eq!(utc_offset_secs(-EPOCH_LIMIT - 1), None);
    }

    /// 1601-01-01, where `FILETIME` counts from, in Unix seconds.
    const EPOCH_LIMIT: i64 = 11_644_473_600;

    #[test]
    fn a_pre_epoch_instant_converts() {
        let offset = offset_secs_at(-86_400_000).expect("a 1969 instant converts");
        assert!(offset.abs() <= 14 * 3600, "{offset}");
    }
}
