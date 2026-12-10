//! The local ports panel's rows: the listening TCP sockets the operating
//! system reports, one row per process and port (a server listening on both
//! IPv4 and IPv6 is one row), and which of them belong to the system so the
//! panel can hide them by default.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::net::IpAddr;

/// One listening TCP socket as the operating system reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Socket {
    pub address: IpAddr,
    pub port: u16,
    pub pid: u32,
}

/// One row of the panel: a process listening on a port, on every address it
/// listens on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub pid: u32,
    /// The process's executable name; `None` when the system would not say.
    pub name: Option<String>,
    /// Sorted, without repeats.
    pub addresses: Vec<IpAddr>,
    /// A Windows service or the kernel rather than something the user ran.
    pub system: bool,
}

/// Windows' own processes that keep ports open. Vendor services can't be
/// listed exhaustively; anything not here shows by default.
const SYSTEM_NAMES: &[&str] = &[
    "system",
    "idle",
    "system idle process",
    "registry",
    "memory compression",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "svchost.exe",
    "spoolsv.exe",
];

/// The panel's rows from the sockets the system reports: one per process
/// and port, sorted by port and then PID. `name_of` names a PID.
pub fn listeners(sockets: &[Socket], name_of: impl Fn(u32) -> Option<String>) -> Vec<Listener> {
    let mut rows: Vec<Listener> = Vec::new();
    for socket in sockets {
        match rows
            .iter_mut()
            .find(|row| row.port == socket.port && row.pid == socket.pid)
        {
            Some(row) => row.addresses.push(socket.address),
            None => rows.push(Listener {
                port: socket.port,
                pid: socket.pid,
                name: None,
                addresses: vec![socket.address],
                system: false,
            }),
        }
    }
    for row in &mut rows {
        row.addresses.sort();
        row.addresses.dedup();
        row.name = name_of(row.pid);
        row.system = is_system(row.pid, row.name.as_deref());
    }
    rows.sort_by_key(|row| (row.port, row.pid));
    rows
}

/// Whether a process is the kernel (PIDs 0 and 4 on Windows) or one of
/// Windows' own services. A process without a name is not assumed to be.
pub fn is_system(pid: u32, name: Option<&str>) -> bool {
    if pid == 0 || pid == 4 {
        return true;
    }
    name.is_some_and(|name| {
        SYSTEM_NAMES
            .iter()
            .any(|system| name.eq_ignore_ascii_case(system))
    })
}

/// The rows the panel shows: system ones only when `show_system` is on.
pub fn visible(listeners: &[Listener], show_system: bool) -> Vec<&Listener> {
    listeners
        .iter()
        .filter(|row| show_system || !row.system)
        .collect()
}

/// A process-table entry with a known creation time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ancestry {
    pub parent: Option<u32>,
    pub started: u64,
}

/// Format resident memory in binary MB or GB. Promote to GB if rounding
/// would display 1024 MB.
pub fn format_process_memory(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * MB;
    if bytes < GB - MB / 2 {
        format!("{} MB", (bytes + MB / 2) / MB)
    } else {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    }
}

/// Format elapsed process time to whole minutes, or whole hours once it
/// reaches a day. Include the smaller unit only when it is nonzero.
pub fn format_process_uptime(seconds: u64) -> String {
    let total_minutes = seconds / 60;
    let total_hours = total_minutes / 60;
    let days = total_hours / 24;
    let hours = total_hours % 24;
    let minutes = total_minutes % 60;
    match (days, hours, minutes) {
        (0, 0, 0) => "<1 min".into(),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

/// One card per owning process. Stop acts on the process, not on a socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub name: Option<String>,
    pub ports: Vec<u16>,
    pub addresses: Vec<IpAddr>,
    pub system: bool,
}

pub fn processes(listeners: &[Listener]) -> Vec<Process> {
    let mut grouped = BTreeMap::new();
    for row in listeners {
        let process = grouped.entry(row.pid).or_insert_with(|| Process {
            pid: row.pid,
            name: row.name.clone(),
            ports: Vec::new(),
            addresses: Vec::new(),
            system: false,
        });
        if process.name.is_none() {
            process.name.clone_from(&row.name);
        }
        process.ports.push(row.port);
        process.addresses.extend(&row.addresses);
        process.system |= row.system;
    }
    let mut cards: Vec<_> = grouped.into_values().collect();
    for process in &mut cards {
        process.ports.sort_unstable();
        process.ports.dedup();
        process.addresses.sort_unstable();
        process.addresses.dedup();
    }
    cards.sort_unstable_by_key(|process| (process.ports[0], process.pid));
    cards
}

/// Newest first, unknown starts last. Break ties by lowest port, retaining
/// the input order for equal keys.
pub fn sort_processes_by_start(cards: &mut [Process], ancestry: &BTreeMap<u32, Ancestry>) {
    cards.sort_by_key(|process| {
        let started = ancestry.get(&process.pid).map(|entry| entry.started);
        (Reverse(started), process.ports.first().copied())
    });
}

pub fn can_stop(process: &Process, own_pid: u32) -> bool {
    process.pid != own_pid && !process.system && !is_system(process.pid, process.name.as_deref())
}

pub fn still_listening(pid: u32, current: &[Listener]) -> bool {
    current.iter().any(|row| row.pid == pid)
}

pub fn matching_row(process: &Process, current: &[Listener]) -> bool {
    current.iter().any(|row| {
        row.pid == process.pid
            && !row.system
            && row.name == process.name
            && process.ports.contains(&row.port)
    })
}

/// Force stop authorizes only the exact set of ports in its confirmation.
pub fn confirmed_ports_match(process: &Process, rows: &[Listener]) -> bool {
    let mut ports = Vec::new();
    for row in rows.iter().filter(|row| row.pid == process.pid) {
        if row.system || row.name != process.name {
            return false;
        }
        ports.push(row.port);
    }
    ports.sort_unstable();
    ports.dedup();
    !ports.is_empty() && ports == process.ports
}

pub fn same_identity(confirmed: Option<u64>, current: Option<u64>) -> bool {
    confirmed.is_some() && confirmed == current
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn formats_process_memory_in_whole_megabytes() {
        const MB: u64 = 1024 * 1024;
        for (bytes, expected) in [(0, "0 MB"), (MB, "1 MB"), (48 * MB, "48 MB")] {
            assert_eq!(format_process_memory(bytes), expected, "{bytes} bytes");
        }
    }

    #[test]
    fn formats_process_memory_in_gigabytes_from_the_rounded_boundary() {
        const MB: u64 = 1024 * 1024;
        const GB: u64 = 1024 * MB;
        for (bytes, expected) in [
            (GB - MB / 2 - 1, "1023 MB"),
            (1023 * MB + 3 * MB / 5, "1.0 GB"),
            (GB, "1.0 GB"),
            (GB + GB / 4, "1.2 GB"),
        ] {
            assert_eq!(format_process_memory(bytes), expected, "{bytes} bytes");
        }
    }

    #[test]
    fn formats_process_uptime_at_unit_boundaries() {
        const MIN: u64 = 60;
        const HOUR: u64 = 60 * MIN;
        const DAY: u64 = 24 * HOUR;
        for (seconds, expected) in [
            (59, "<1 min"),
            (MIN, "1 min"),
            (59 * MIN, "59 min"),
            (HOUR, "1 h"),
            (2 * HOUR + 5 * MIN, "2 h 5 min"),
            (DAY - MIN, "23 h 59 min"),
            (DAY, "1 d"),
            (3 * DAY + 4 * HOUR, "3 d 4 h"),
        ] {
            assert_eq!(
                format_process_uptime(seconds),
                expected,
                "{seconds} seconds"
            );
        }
    }

    #[test]
    fn sorts_process_cards_newest_first_then_by_port_and_keeps_ties_stable() {
        let rows = listeners(
            &[
                socket(LOCAL4, 1000, 1),
                socket(LOCAL4, 1003, 2),
                socket(LOCAL4, 1002, 3),
                socket(LOCAL4, 1001, 4),
                socket(LOCAL4, 1001, 5),
                socket(LOCAL4, 999, 6),
            ],
            names,
        );
        let ancestry = [(2, 20), (3, 20), (6, 10)]
            .into_iter()
            .map(|(pid, started)| {
                (
                    pid,
                    Ancestry {
                        parent: None,
                        started,
                    },
                )
            })
            .collect();
        let mut cards = processes(&rows);
        cards.reverse();
        sort_processes_by_start(&mut cards, &ancestry);
        assert_eq!(
            cards.iter().map(|card| card.pid).collect::<Vec<_>>(),
            [3, 2, 6, 1, 5, 4]
        );
    }

    fn socket(address: IpAddr, port: u16, pid: u32) -> Socket {
        Socket { address, port, pid }
    }

    fn names(pid: u32) -> Option<String> {
        match pid {
            4 => Some("System".into()),
            900 => Some("svchost.exe".into()),
            1200 => Some("node.exe".into()),
            1300 => Some("python.exe".into()),
            _ => None,
        }
    }

    const ANY4: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    const ANY6: IpAddr = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
    const LOCAL4: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    #[test]
    fn one_row_per_process_and_port_across_ipv4_and_ipv6() {
        let rows = listeners(
            &[
                socket(ANY6, 3000, 1200),
                socket(ANY4, 3000, 1200),
                socket(ANY4, 3000, 1200),
            ],
            names,
        );
        assert_eq!(
            rows,
            vec![Listener {
                port: 3000,
                pid: 1200,
                name: Some("node.exe".into()),
                addresses: vec![ANY4, ANY6],
                system: false,
            }]
        );
    }

    #[test]
    fn rows_sort_by_port_then_pid_and_keep_unknown_names() {
        let rows = listeners(
            &[
                socket(LOCAL4, 8766, 1300),
                socket(ANY4, 135, 900),
                socket(LOCAL4, 8765, 7777),
                socket(LOCAL4, 8765, 1300),
            ],
            names,
        );
        let keys: Vec<_> = rows.iter().map(|r| (r.port, r.pid)).collect();
        assert_eq!(
            keys,
            vec![(135, 900), (8765, 1300), (8765, 7777), (8766, 1300)]
        );
        assert_eq!(rows[2].name, None);
        assert!(
            !rows[2].system,
            "an unnamed process is not hidden as system"
        );
    }

    #[test]
    fn kernel_and_windows_services_are_system() {
        assert!(is_system(0, None));
        assert!(is_system(4, Some("System")));
        assert!(is_system(900, Some("svchost.exe")));
        assert!(is_system(901, Some("LSASS.EXE")));
        assert!(is_system(902, Some("spoolsv.exe")));
        assert!(!is_system(1200, Some("node.exe")));
        assert!(!is_system(1300, Some("python.exe")));
        assert!(!is_system(1400, None));
    }

    #[test]
    fn cards_group_by_pid_with_sorted_unique_ports_and_addresses() {
        let mut rows = listeners(
            &[
                socket(ANY6, 8766, 1300),
                socket(LOCAL4, 8765, 1300),
                socket(LOCAL4, 8765, 7777),
                socket(LOCAL4, 8766, 1300),
                socket(ANY4, 135, 900),
            ],
            names,
        );
        rows.reverse();
        rows.push(rows[1].clone());
        let cards = processes(&rows);
        assert_eq!(
            cards.iter().map(|p| p.pid).collect::<Vec<_>>(),
            [900, 1300, 7777]
        );
        assert_eq!(cards[1].name.as_deref(), Some("python.exe"));
        assert_eq!(cards[1].ports, [8765, 8766]);
        assert_eq!(cards[1].addresses, [LOCAL4, ANY6]);
        assert!(!cards[1].system);
        assert!(cards[0].system);
        assert_eq!(cards[2].name, None);
        assert!(processes(&[]).is_empty());
    }

    #[test]
    fn only_other_non_system_processes_can_be_stopped() {
        let cards = processes(&listeners(
            &[socket(ANY4, 135, 900), socket(LOCAL4, 8765, 1300)],
            names,
        ));
        assert!(!can_stop(&cards[0], 1200));
        assert!(!can_stop(&cards[1], 1300));
        assert!(can_stop(&cards[1], 1200));
    }

    #[test]
    fn revalidation_follows_the_same_process_to_a_replacement_port() {
        let rows = listeners(&[socket(LOCAL4, 8765, 1300), socket(ANY4, 135, 900)], names);
        assert!(still_listening(1300, &rows));
        let moved = listeners(
            &[socket(LOCAL4, 8766, 1300), socket(LOCAL4, 8765, 900)],
            names,
        );
        assert!(still_listening(1300, &moved));
        assert!(!still_listening(7777, &moved));
        assert!(!still_listening(1300, &[]));
        assert!(same_identity(Some(100), Some(100)));
        assert!(!same_identity(Some(100), Some(101)));
        assert!(!same_identity(Some(100), None));
        assert!(!same_identity(None, Some(100)));
        assert!(!same_identity(None, None));
    }

    #[test]
    fn a_process_matches_while_one_confirmed_port_belongs_to_it() {
        let confirmed = listeners(&[socket(LOCAL4, 8765, 1300)], names);
        let target = &processes(&confirmed)[0];
        let mut current = listeners(
            &[socket(LOCAL4, 8766, 1300), socket(ANY6, 8765, 900)],
            names,
        );
        assert!(!matching_row(target, &current));
        current.push(confirmed[0].clone());
        assert!(matching_row(target, &current));
    }

    #[test]
    fn force_requires_the_complete_confirmed_port_set() {
        let confirmed = listeners(
            &[socket(LOCAL4, 8765, 1300), socket(ANY6, 8766, 1300)],
            names,
        );
        let target = &processes(&confirmed)[0];
        assert!(confirmed_ports_match(target, &confirmed));
        assert!(!confirmed_ports_match(target, &confirmed[..1]));
        let added = listeners(
            &[
                socket(LOCAL4, 8765, 1300),
                socket(LOCAL4, 8766, 1300),
                socket(LOCAL4, 8767, 1300),
            ],
            names,
        );
        assert!(!confirmed_ports_match(target, &added));
        let other = listeners(
            &[socket(LOCAL4, 8765, 1300), socket(ANY6, 8766, 1200)],
            names,
        );
        assert!(!confirmed_ports_match(target, &other));
    }

    #[test]
    fn system_rows_are_hidden_unless_asked_for() {
        let rows = listeners(
            &[
                socket(ANY4, 135, 900),
                socket(ANY4, 445, 4),
                socket(LOCAL4, 8765, 1300),
            ],
            names,
        );
        let ports = |show| {
            visible(&rows, show)
                .iter()
                .map(|r| r.port)
                .collect::<Vec<_>>()
        };
        assert_eq!(ports(false), vec![8765]);
        assert_eq!(ports(true), vec![135, 445, 8765]);
    }
}
