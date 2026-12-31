use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Battery {
    level: u8,
    charging: bool,
}

impl Battery {
    fn json(self) -> Value {
        json!({"level": self.level, "charging": self.charging})
    }
}

pub fn value() -> Value {
    read().map_or(Value::Null, Battery::json)
}

pub fn parse(value: &Value) -> Option<Value> {
    let level = u8::try_from(value["level"].as_u64()?)
        .ok()
        .filter(|level| *level <= 100)?;
    Some(json!({"level": level, "charging": value["charging"].as_bool()?}))
}

fn read() -> Option<Battery> {
    #[cfg(target_os = "linux")]
    {
        linux(std::path::Path::new("/sys/class/power_supply"))
    }
    #[cfg(target_os = "macos")]
    {
        let mut command = pi_rpc::command("pmset");
        command.args(["-g", "batt"]);
        let (ok, out) = pi_rpc::output_within(&mut command, std::time::Duration::from_secs(5))?;
        ok.then(|| pmset(&out)).flatten()
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct PowerStatus {
            ac: u8,
            flag: u8,
            percent: u8,
            reserved: u8,
            remaining: u32,
            full: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemPowerStatus(status: *mut PowerStatus) -> i32;
        }
        let mut status = PowerStatus {
            ac: 0,
            flag: 0,
            percent: 0,
            reserved: 0,
            remaining: 0,
            full: 0,
        };
        (unsafe { GetSystemPowerStatus(&mut status) } != 0)
            .then(|| windows(status.ac, status.flag, status.percent))
            .flatten()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

#[cfg(any(test, windows))]
fn windows(ac: u8, flag: u8, percent: u8) -> Option<Battery> {
    if flag == 255 || flag & 128 != 0 || percent > 100 {
        return None;
    }
    Some(Battery {
        level: percent,
        charging: ac == 1 || flag & 8 != 0,
    })
}

#[cfg(any(test, target_os = "linux"))]
fn linux(root: &std::path::Path) -> Option<Battery> {
    let text = |dir: &std::path::Path, name: &str| {
        std::fs::read_to_string(dir.join(name))
            .map(|value| value.trim().to_string())
            .unwrap_or_default()
    };
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path();
        if text(&dir, "type") != "Battery"
            || text(&dir, "scope") == "Device"
            || text(&dir, "present") == "0"
        {
            continue;
        }
        let capacity = text(&dir, "capacity").parse::<u8>().ok().or_else(|| {
            let ratio = |now: &str, full: &str| {
                let now = text(&dir, now).parse::<f64>().ok()?;
                let full = text(&dir, full).parse::<f64>().ok()?;
                (full > 0.0).then(|| ((now / full) * 100.0).round() as u8)
            };
            ratio("energy_now", "energy_full").or_else(|| ratio("charge_now", "charge_full"))
        });
        let Some(level) = capacity.filter(|level| *level <= 100) else {
            continue;
        };
        let charging = matches!(text(&dir, "status").as_str(), "Charging" | "Full");
        return Some(Battery { level, charging });
    }
    None
}

#[cfg(any(test, target_os = "macos"))]
fn pmset(text: &str) -> Option<Battery> {
    let line = text.lines().find(|line| line.contains('%'))?;
    if line.contains("present: false") {
        return None;
    }
    let level = line
        .split('%')
        .next()?
        .split_whitespace()
        .last()?
        .parse::<u8>()
        .ok()
        .filter(|level| *level <= 100)?;
    let state = line.split(';').nth(1)?.trim();
    Some(Battery {
        level,
        charging: matches!(state, "charging" | "charged" | "finishing charge"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(level: u8, charging: bool) -> Option<Battery> {
        Some(Battery { level, charging })
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-battery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn supply(root: &std::path::Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, value) in files {
            std::fs::write(dir.join(file), format!("{value}\n")).unwrap();
        }
    }

    #[test]
    fn a_battery_answer_is_a_level_and_a_state() {
        assert_eq!(
            parse(&json!({"level": 85, "charging": true})),
            Some(json!({"level": 85, "charging": true}))
        );
        for bad in [
            json!({"level": 101, "charging": true}),
            json!({"level": -1, "charging": true}),
            json!({"level": 50}),
            json!(null),
        ] {
            assert_eq!(parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn windows_reads_only_a_system_battery_with_a_percentage() {
        assert_eq!(windows(1, 8, 85), b(85, true));
        assert_eq!(windows(0, 1, 42), b(42, false));
        assert_eq!(windows(1, 128, 100), None);
        assert_eq!(windows(255, 255, 255), None);
        assert_eq!(windows(1, 8, 101), None);
    }

    #[test]
    fn linux_skips_peripherals_and_reads_capacity_or_the_charge_ratio() {
        let root = scratch("linux");
        supply(
            &root,
            "hidpp_battery_0",
            &[("type", "Battery"), ("scope", "Device"), ("capacity", "12")],
        );
        supply(&root, "AC", &[("type", "Mains"), ("online", "1")]);
        supply(
            &root,
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "80"),
                ("status", "Charging"),
            ],
        );
        assert_eq!(linux(&root), b(80, true));
        let _ = std::fs::remove_dir_all(&root);
        let root = scratch("linux-ratio");
        supply(
            &root,
            "BAT0",
            &[
                ("type", "Battery"),
                ("energy_now", "30000000"),
                ("energy_full", "60000000"),
                ("status", "Discharging"),
            ],
        );
        assert_eq!(linux(&root), b(50, false));
        let _ = std::fs::remove_dir_all(&root);
        let root = scratch("linux-none");
        supply(
            &root,
            "hidpp_battery_0",
            &[("type", "Battery"), ("scope", "Device"), ("capacity", "50")],
        );
        assert_eq!(linux(&root), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pmset_reads_the_internal_battery_and_its_state() {
        let line = |state: &str, present: &str| {
            format!(
                "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t85%; {state}; 1:15 remaining present: {present}\n"
            )
        };
        assert_eq!(pmset(&line("charging", "true")), b(85, true));
        assert_eq!(pmset(&line("charged", "true")), b(85, true));
        assert_eq!(pmset(&line("discharging", "true")), b(85, false));
        assert_eq!(pmset(&line("discharging", "false")), None);
        assert_eq!(pmset("Now drawing from 'AC Power'\n"), None);
    }
}
