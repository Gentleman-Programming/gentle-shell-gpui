//! Which TCP ports the processes of this machine listen on, where each
//! process works and what it runs: `lsof` and `ps` on macOS and other Unix
//! systems, `/proc` on Linux. A command line can hold secrets: it is read
//! here and never logged.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long listing this machine's ports may take.
#[cfg_attr(target_os = "linux", allow(dead_code))]
const LIST_DEADLINE: Duration = Duration::from_secs(10);

/// A TCP listener of this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listener {
    /// What it is bound to; unspecified for every address.
    address: IpAddr,
    port: u16,
    pid: Option<u32>,
    process: Option<String>,
}

/// This machine's TCP listeners: `lsof`.
#[cfg(not(target_os = "linux"))]
fn listeners() -> Result<Vec<Listener>, String> {
    let program = pi_rpc::find_program("lsof").unwrap_or_else(|| PathBuf::from("/usr/sbin/lsof"));
    let mut command = pi_rpc::command(&program);
    command
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when nothing listens: what it printed says.
    let (_, out) = pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .ok_or_else(|| "lsof could not list this machine's ports".to_string())?;
    Ok(parse_lsof(&out))
}

/// This machine's TCP listeners: `/proc/net/tcp` and `tcp6`.
#[cfg(target_os = "linux")]
fn listeners() -> Result<Vec<Listener>, String> {
    proc_listeners(Path::new("/proc"))
}

/// The listeners `lsof -nP -iTCP -sTCP:LISTEN -F pcn` prints: `p<pid>` and
/// `c<command>` for a process, then `n<address>:<port>` per listener.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_lsof(out: &str) -> Vec<Listener> {
    let (mut pid, mut process) = (None, None);
    let mut found = Vec::new();
    for line in out.lines() {
        let Some(field) = line.chars().next() else {
            continue;
        };
        let value = &line[field.len_utf8()..];
        match field {
            'p' => {
                pid = value.parse().ok();
                process = None;
            }
            'c' => process = Some(value.to_string()).filter(|name| !name.is_empty()),
            'n' => {
                let Some((host, port)) = value.rsplit_once(':') else {
                    continue;
                };
                let address = match host {
                    "*" => Some(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
                    host => host
                        .strip_prefix('[')
                        .and_then(|host| host.strip_suffix(']'))
                        .unwrap_or(host)
                        .parse()
                        .ok(),
                };
                if let (Some(address), Ok(port)) = (address, port.parse()) {
                    found.push(Listener {
                        address,
                        port,
                        pid,
                        process: process.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    found
}

/// The listeners in `proc`'s `net/tcp` and `net/tcp6`, with the process
/// that holds each when it can be read.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_listeners(proc: &Path) -> Result<Vec<Listener>, String> {
    let mut found = Vec::new();
    let mut read = false;
    for file in ["net/tcp", "net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(proc.join(file)) {
            read = true;
            found.extend(parse_proc_net_tcp(&text));
        }
    }
    if !read {
        return Err("could not read this machine's ports in /proc/net/tcp".into());
    }
    let inodes = found.iter().map(|(_, inode)| *inode).collect();
    let owners = socket_owners(proc, &inodes);
    Ok(found
        .into_iter()
        .map(|(socket, inode)| {
            let pid = owners.get(&inode).copied();
            let process = pid
                .and_then(|pid| {
                    std::fs::read_to_string(proc.join(pid.to_string()).join("comm")).ok()
                })
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty());
            Listener {
                address: socket.ip(),
                port: socket.port(),
                pid,
                process,
            }
        })
        .collect())
}

/// The listening sockets (state `0A`) of a `/proc/net/tcp` or `tcp6` table,
/// with their inodes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_net_tcp(text: &str) -> Vec<(SocketAddr, u64)> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(3) != Some(&"0A") {
                return None;
            }
            let (address, port) = fields.get(1)?.split_once(':')?;
            let port = u16::from_str_radix(port, 16).ok()?;
            let inode = fields.get(9)?.parse::<u64>().ok()?;
            Some((SocketAddr::new(proc_address(address)?, port), inode))
        })
        .collect()
}

/// An address as `/proc/net/tcp` prints it: 32-bit words in hex, each in
/// the machine's byte order.
fn proc_address(hex: &str) -> Option<IpAddr> {
    if !hex.is_ascii() {
        return None;
    }
    let mut bytes = Vec::with_capacity(16);
    for word in hex.as_bytes().chunks(8) {
        let word = std::str::from_utf8(word).ok()?;
        if word.len() != 8 {
            return None;
        }
        bytes.extend(u32::from_str_radix(word, 16).ok()?.to_ne_bytes());
    }
    match bytes.len() {
        4 => Some(IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?)),
        16 => Some(IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?)),
        _ => None,
    }
}

/// Which process holds each socket of `inodes`, from `proc`'s
/// `<pid>/fd/*` links (`socket:[<inode>]`); those it can't read are left
/// out.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn socket_owners(proc: &Path, inodes: &HashSet<u64>) -> HashMap<u64, u32> {
    let mut owners = HashMap::new();
    let Ok(processes) = std::fs::read_dir(proc) else {
        return owners;
    };
    for process in processes.flatten() {
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|pid| pid.parse().ok())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let inode = link
                .to_str()
                .and_then(|link| link.strip_prefix("socket:["))
                .and_then(|link| link.strip_suffix(']'))
                .and_then(|inode| inode.parse::<u64>().ok());
            if let Some(inode) = inode.filter(|inode| inodes.contains(inode)) {
                owners.entry(inode).or_insert(pid);
            }
        }
        if owners.len() == inodes.len() {
            break;
        }
    }
    owners
}

/// The folders processes `pids` work in: one `lsof` for them all. Those
/// it can't read (gone, another user's) are left out; why none could be,
/// when `lsof` didn't run or didn't end within [`LIST_DEADLINE`].
#[cfg(not(target_os = "linux"))]
fn process_cwds(pids: &[u32]) -> Result<HashMap<u32, PathBuf>, String> {
    if pids.is_empty() {
        return Ok(HashMap::new());
    }
    let program = pi_rpc::find_program("lsof").unwrap_or_else(|| PathBuf::from("/usr/sbin/lsof"));
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut command = pi_rpc::command(&program);
    command
        .args(["-a", "-p", &list, "-d", "cwd", "-Fpn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when one of them can't be read: what it printed says.
    pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .map(|(_, out)| parse_lsof_cwd(&out))
        .ok_or_else(|| "lsof could not say which folder each server works in".to_string())
}

/// The folders processes `pids` work in: `/proc/<pid>/cwd`. Those it
/// can't read (gone, another user's, deleted) are left out.
#[cfg(target_os = "linux")]
fn process_cwds(pids: &[u32]) -> Result<HashMap<u32, PathBuf>, String> {
    Ok(pids
        .iter()
        .filter_map(|pid| Some((*pid, pi_rpc::process_cwd(*pid)?)))
        .collect())
}

/// The folders `lsof -a -p <pids> -d cwd -Fpn` prints: `p<pid>`, then
/// `fcwd` and `n<folder>`, per process; only absolute folders.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_lsof_cwd(out: &str) -> HashMap<u32, PathBuf> {
    let mut pid = None;
    let mut cwds = HashMap::new();
    for line in out.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse::<u32>().ok();
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid)
            && Path::new(path).is_absolute()
        {
            cwds.entry(pid).or_insert_with(|| PathBuf::from(path));
        }
    }
    cwds
}

/// The command lines of processes `pids`, their words: one `ps` for them
/// all. Those it can't read (gone) are left out.
#[cfg(not(target_os = "linux"))]
fn command_lines(pids: &[u32]) -> HashMap<u32, Vec<String>> {
    if pids.is_empty() {
        return HashMap::new();
    }
    let program = pi_rpc::find_program("ps").unwrap_or_else(|| PathBuf::from("/bin/ps"));
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut command = pi_rpc::command(&program);
    // `-ww`: whole lines, whatever `COLUMNS` says.
    command
        .args(["-ww", "-o", "pid=,command=", "-p", &list])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // It fails when one of them is gone: what it printed says.
    pi_rpc::output_within(&mut command, LIST_DEADLINE)
        .map(|(_, out)| parse_ps(&out))
        .unwrap_or_default()
}

/// The command lines of processes `pids`, their arguments:
/// `/proc/<pid>/cmdline`. Those it can't read are left out.
#[cfg(target_os = "linux")]
fn command_lines(pids: &[u32]) -> HashMap<u32, Vec<String>> {
    pids.iter()
        .filter_map(|pid| {
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let args = parse_cmdline(&line);
            (!args.is_empty()).then_some((*pid, args))
        })
        .collect()
}

/// The command lines `ps -o pid=,command=` prints, a process a line: its
/// words ([`words_of`]).
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_ps(out: &str) -> HashMap<u32, Vec<String>> {
    out.lines()
        .filter_map(|line| {
            let (pid, line) = line.trim().split_once(char::is_whitespace)?;
            let args = words_of(line);
            (!args.is_empty()).then_some((pid.parse().ok()?, args))
        })
        .collect()
}

/// The longest path looked for in a command line, in bytes (`PATH_MAX`).
const PATH_WITHIN: usize = 1024;

/// The words of a command line whose arguments `ps` joined with spaces: a
/// path that is no file up to its first space is taken with the words after
/// it, up to where it is one (`/Users/me/My App/vite`), else left cut. Up to
/// the next one that starts a path only, so each is tried once.
fn words_of(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let mut ends = rest
            .match_indices(char::is_whitespace)
            .map(|(end, _)| end)
            .chain([rest.len()]);
        let first = ends.next().unwrap_or(rest.len());
        let end = if rest.starts_with('/') && !Path::new(&rest[..first]).is_file() {
            let until = rest.find(" /").unwrap_or(rest.len()).min(PATH_WITHIN);
            ends.take_while(|end| *end <= until)
                .find(|end| Path::new(&rest[..*end]).is_file())
                .unwrap_or(first)
        } else {
            first
        };
        words.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    words
}

/// The arguments of a `/proc/<pid>/cmdline`: NUL-separated, none empty.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_cmdline(line: &[u8]) -> Vec<String> {
    line.split(|byte| *byte == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect()
}

/// The processes of `listeners`, once each.
fn pids_of(listeners: &[Listener]) -> Vec<u32> {
    let mut pids: Vec<u32> = listeners.iter().filter_map(|found| found.pid).collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener(address: &str, port: u16, pid: Option<u32>, process: Option<&str>) -> Listener {
        Listener {
            address: address.parse().unwrap(),
            port,
            pid,
            process: process.map(str::to_string),
        }
    }

    #[test]
    fn lsof_lists_each_process_listeners_by_address() {
        let out = "p678\ncrapportd\nf11\nn*:62034\nf12\nn*:62034\n\
                   p909\ncmoshi-hook\nf8\nn127.0.0.1:24543\n\
                   p1200\ncnode\nf20\nn[::1]:5173\nf21\nn[::]:3000\nf22\nn192.168.1.4:8080\n\
                   p1300\nclocalhost-only\nf3\nnlocalhost:9000\n";
        assert_eq!(
            parse_lsof(out),
            vec![
                listener("0.0.0.0", 62034, Some(678), Some("rapportd")),
                listener("0.0.0.0", 62034, Some(678), Some("rapportd")),
                listener("127.0.0.1", 24543, Some(909), Some("moshi-hook")),
                listener("::1", 5173, Some(1200), Some("node")),
                listener("::", 3000, Some(1200), Some("node")),
                listener("192.168.1.4", 8080, Some(1200), Some("node")),
            ]
        );
        assert_eq!(parse_lsof(""), vec![]);
    }

    #[test]
    fn proc_net_tcp_lists_its_listening_sockets_with_their_inodes() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41234 1 0000000000000000 100 0 0 10 0\n\
           1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41235 1 0000000000000000 100 0 0 10 0\n\
           2: 0100007F:1435 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 41236 1 0000000000000000 20 4 30 10 -1\n";
        assert_eq!(
            parse_proc_net_tcp(tcp),
            vec![
                ("127.0.0.1:5173".parse().unwrap(), 41234),
                ("0.0.0.0:3000".parse().unwrap(), 41235),
            ]
        );
        let tcp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 00000000000000000000000001000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51000 1 0000000000000000 100 0 0 10 0\n\
           1: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51001 1 0000000000000000 100 0 0 10 0\n\
           2: 0000000000000000FFFF00000100007F:2328 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 51002 1 0000000000000000 100 0 0 10 0\n\
           3: bad\n";
        assert_eq!(
            parse_proc_net_tcp(tcp6),
            vec![
                ("[::1]:8080".parse().unwrap(), 51000),
                ("[::]:80".parse().unwrap(), 51001),
                ("[::ffff:127.0.0.1]:9000".parse().unwrap(), 51002),
            ]
        );
    }

    #[test]
    fn a_socket_is_owned_by_the_process_whose_fd_links_to_it() {
        let proc = std::env::temp_dir().join(format!("gss-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc);
        for (pid, links) in [
            ("41", &["socket:[100]", "/dev/null"][..]),
            ("42", &["socket:[200]", "socket:[300]"][..]),
            ("self", &["socket:[100]"][..]),
        ] {
            let fd = proc.join(pid).join("fd");
            std::fs::create_dir_all(&fd).unwrap();
            for (n, link) in links.iter().enumerate() {
                std::os::unix::fs::symlink(link, fd.join(n.to_string())).unwrap();
            }
        }
        std::fs::write(proc.join("42").join("comm"), "node\n").unwrap();
        std::fs::create_dir_all(proc.join("net")).unwrap();
        std::fs::write(
            proc.join("net").join("tcp"),
            "  sl  local_address rem_address   st\n\
               0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 200 1\n\
               1: 0100007F:1436 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 999 1\n",
        )
        .unwrap();
        let owners = socket_owners(&proc, &HashSet::from([100, 300, 999]));
        let listed = proc_listeners(&proc);
        std::fs::remove_dir_all(&proc).unwrap();
        assert_eq!(owners, HashMap::from([(100, 41), (300, 42)]));
        assert_eq!(
            listed,
            Ok(vec![
                listener("127.0.0.1", 5173, Some(42), Some("node")),
                listener("127.0.0.1", 5174, None, None),
            ])
        );
        assert!(proc_listeners(Path::new("/nonexistent-proc")).is_err());
    }

    #[test]
    fn lsof_says_each_process_s_working_folder() {
        // As `lsof -a -p 67560,1,73590 -d cwd -Fpn` printed it on macOS:
        // pid 1 is another user's, so it isn't there.
        let out = "p67560\nfcwd\nn/private/tmp\n\
                   p73590\nfcwd\nn/Users/me/Projects/my app\n\
                   p80\nfcwd\nnrelative/dir\n\
                   pbad\nfcwd\nn/nowhere\n\
                   p81\nfcwd\n";
        assert_eq!(
            parse_lsof_cwd(out),
            HashMap::from([
                (67560, PathBuf::from("/private/tmp")),
                (73590, PathBuf::from("/Users/me/Projects/my app")),
            ])
        );
        assert_eq!(parse_lsof_cwd(""), HashMap::new());
    }

    /// A command line as `ps` prints it: its words.
    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn ps_says_each_process_s_command_line() {
        // As `ps -ww -o pid=,command= -p 46013,46100,…` printed it on macOS.
        let out = "46013 next-server (v16.3.6)\n\
                   \x20 46100 node /Users/me/urbanmate/node_modules/.bin/vite\n\
                   46101 node /Users/me/urbanmate/node_modules/next/dist/bin/next dev\n\
                   \x20  801 python3 -m http.server 8000\n\
                   \x20 9999 /Library/Java/JavaVirtualMachines/temurin-21.jre/Contents/Home/bin/java \
                   -classpath /Users/me/.maestro/lib/maestro-cli.jar:/Users/me/.maestro/lib/kotlin.jar \
                   maestro.cli.AppKt studio\n\
                   bad line\n\
                   \x20 77\n\
                   \n";
        let lines = parse_ps(out);
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert_eq!(lines[&46013], words("next-server (v16.3.6)"));
        assert_eq!(
            lines[&46100],
            words("node /Users/me/urbanmate/node_modules/.bin/vite")
        );
        assert_eq!(lines[&801], words("python3 -m http.server 8000"));
        assert_eq!(lines[&9999].len(), 5);
        assert_eq!(parse_ps(""), HashMap::new());
    }

    #[test]
    fn proc_cmdline_says_a_process_s_arguments() {
        assert_eq!(
            parse_cmdline(b"node\0/srv/app/node_modules/.bin/vite\0--port\x005173\0"),
            words("node /srv/app/node_modules/.bin/vite --port 5173")
        );
        // A process that renamed itself: its title, padded with NULs.
        assert_eq!(
            parse_cmdline(b"next-server (v16.3.6)\0\0\0\0"),
            vec!["next-server (v16.3.6)".to_string()]
        );
        assert_eq!(parse_cmdline(b""), Vec::<String>::new());
    }
}
