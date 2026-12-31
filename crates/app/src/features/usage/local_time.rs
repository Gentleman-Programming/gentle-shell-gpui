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
    use windows::Win32::System::Time::{
        DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation, TIME_ZONE_ID_INVALID,
    };
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `zone` is a local, alive for the call.
    let known = unsafe { GetDynamicTimeZoneInformation(&mut zone) } != TIME_ZONE_ID_INVALID;
    offset_in(known.then_some(&zone), secs)
}

/// Seconds east of UTC at `secs` in `zone`, or in the machine's active zone
/// without one.
#[cfg(windows)]
fn offset_in(
    zone: Option<&windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION>,
    secs: i64,
) -> Option<i64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
        SystemTimeToTzSpecificLocalTimeEx,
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
    // SAFETY: every pointer is to a local above or to `zone`, alive for the
    // whole call.
    // The Ex call applies the zone's dynamic DST rules for the instant; the
    // plain call, with the machine's active zone, is the fallback.
    unsafe {
        FileTimeToSystemTime(&utc_file, &mut utc).ok()?;
        let converted = zone.is_some_and(|zone| {
            SystemTimeToTzSpecificLocalTimeEx(Some(zone), &utc, &mut local).is_ok()
        });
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
    let time: libc::time_t = secs;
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

    /// Instants in Central European time and their offset: winter and summer,
    /// and each side of both of 2026's switches (01:00 UTC).
    pub(super) const CENTRAL_EUROPE: [(i64, i64); 6] = [
        (1_768_435_200, 3_600), // 2026-01-15 00:00 UTC
        (1_774_745_999, 3_600), // 2026-03-29 00:59:59
        (1_774_746_000, 7_200), // 2026-03-29 01:00:00
        (1_784_073_600, 7_200), // 2026-07-15 00:00
        (1_792_889_999, 7_200), // 2026-10-25 00:59:59
        (1_792_890_000, 3_600), // 2026-10-25 01:00:00
    ];

    /// Each instant takes the daylight-saving rule in force at it, whatever
    /// the season now. The C library reads `TZ` once for the whole process,
    /// so a child of this test's own has it.
    #[cfg(unix)]
    #[test]
    fn an_instant_takes_the_offset_of_its_own_season() {
        const CHILD: &str = "GENTLE_LOCAL_TIME_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            for (secs, offset) in CENTRAL_EUROPE {
                assert_eq!(offset_secs_at(secs * 1000), Some(offset), "{secs}");
            }
            return;
        }
        let (_, module) = module_path!().split_once("::").unwrap();
        let name = format!("{module}::an_instant_takes_the_offset_of_its_own_season");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name])
            // The rule itself, so it needs no zone files.
            .envs([(CHILD, "1"), ("TZ", "CET-1CEST,M3.5.0,M10.5.0/3")])
            .output()
            .unwrap();
        let told = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{told}");
        assert!(told.contains("1 passed"), "the child ran the test: {told}");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::tests::CENTRAL_EUROPE;
    use super::{offset_in, offset_secs_at, utc_offset_secs};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::System::Time::{
        DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, GetTimeZoneInformation,
        TIME_ZONE_INFORMATION,
    };

    // `TIME_ZONE_ID_STANDARD` and `TIME_ZONE_ID_DAYLIGHT` (winnt.h).
    const STANDARD: u32 = 1;
    const DAYLIGHT: u32 = 2;

    fn now() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    /// The zone Windows keeps under `key`, whatever the machine's own is.
    fn zone(key: &str) -> DYNAMIC_TIME_ZONE_INFORMATION {
        for index in 0.. {
            let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
            // SAFETY: `zone` is a local, alive for the call.
            let status = unsafe { EnumDynamicTimeZoneInformation(index, &mut zone) };
            assert_eq!(status, 0, "Windows has no zone {key}");
            let name = String::from_utf16_lossy(&zone.TimeZoneKeyName);
            // What follows the first NUL is not the name.
            if name.split('\0').next() == Some(key) {
                return zone;
            }
        }
        unreachable!()
    }

    /// Each instant takes the daylight-saving rule in force at it, whatever
    /// the season now.
    #[test]
    fn an_instant_takes_the_offset_of_its_own_season() {
        let madrid = zone("Romance Standard Time");
        for (secs, offset) in CENTRAL_EUROPE {
            assert_eq!(offset_in(Some(&madrid), secs), Some(offset), "{secs}");
        }
    }

    /// The United States moved its switch to March in 2007: the same date
    /// has another offset the year before.
    #[test]
    fn an_instant_takes_the_rule_of_its_own_year() {
        let new_york = zone("Eastern Standard Time");
        // March 20, 12:00 UTC, of 2006 and 2007.
        assert_eq!(offset_in(Some(&new_york), 1_142_856_000), Some(-5 * 3600));
        assert_eq!(offset_in(Some(&new_york), 1_174_392_000), Some(-4 * 3600));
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
