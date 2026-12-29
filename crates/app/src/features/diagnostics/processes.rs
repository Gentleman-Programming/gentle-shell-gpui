//! The computer's processes, as a recording and the title bar's meter
//! (`features/resource_meter`) read them.

use std::ffi::OsString;

use gentle_core::diagnostics::Process;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Reads the process table again and again: CPU use is what each process
/// took between two reads.
pub struct ProcessTable {
    system: System,
    kind: ProcessRefreshKind,
}

impl ProcessTable {
    /// Of every process, its CPU and resident memory.
    pub fn new() -> Self {
        Self::with(ProcessRefreshKind::new().with_cpu().with_memory())
    }

    /// Only which processes there are, for who asks the system for the rest.
    pub fn bare() -> Self {
        Self::with(ProcessRefreshKind::new())
    }

    fn with(kind: ProcessRefreshKind) -> Self {
        // Linux: by default it keeps a file open for every process and thread
        // of the computer until the next read. Elsewhere it does nothing.
        sysinfo::set_open_files_limit(0);
        Self {
            system: System::new(),
            kind,
        }
    }

    pub fn refresh(&mut self) {
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, self.kind);
    }

    /// The computer's logical CPUs, as the last read counted them to tell the
    /// processes' CPU; `None` where it didn't need them (macOS).
    pub fn cores(&self) -> Option<usize> {
        Some(self.system.cpus().len()).filter(|cores| *cores > 0)
    }

    pub fn list(&self) -> Vec<Process> {
        self.system
            .processes()
            .values()
            // Linux lists threads as tasks; they are counted in their process.
            .filter(|p| p.thread_kind().is_none())
            .map(|p| Process {
                pid: p.pid().as_u32(),
                parent: p.parent().map(Pid::as_u32),
                name: p.name().to_string_lossy().into_owned(),
                cpu: p.cpu_usage(),
                rss: p.memory(),
                started: p.start_time(),
            })
            .collect()
    }
}

/// The computer's memory, in bytes.
pub fn total_memory() -> u64 {
    let mut system = System::new();
    system.refresh_memory();
    system.total_memory()
}

/// How a process was started.
pub struct Launch<const N: usize> {
    /// Another user's has nothing else to read.
    pub this_users: bool,
    pub arguments: Vec<OsString>,
    /// Of the environment's variables asked for.
    pub values: [Option<OsString>; N],
}

/// How process `pid` was started. `None` when it can't be read, now or ever.
pub fn launch<const N: usize>(pid: u32, variables: [&str; N]) -> Option<Launch<N>> {
    let (pid, own) = (Pid::from_u32(pid), sysinfo::get_current_pid().ok()?);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid, own]),
        ProcessRefreshKind::new()
            .with_user(UpdateKind::Always)
            .with_cmd(UpdateKind::Always)
            .with_environ(UpdateKind::Always),
    );
    let process = system.process(pid)?;
    let this_users = process.user_id()? == system.process(own)?.user_id()?;
    if this_users && (process.cmd().is_empty() || process.environ().is_empty()) {
        return None;
    }
    let values = variables.map(|variable| {
        process.environ().iter().find_map(|entry| {
            let (name, value) = entry.to_str()?.split_once('=')?;
            (name == variable).then(|| OsString::from(value))
        })
    });
    Some(Launch {
        this_users,
        arguments: process.cmd().to_vec(),
        values,
    })
}
