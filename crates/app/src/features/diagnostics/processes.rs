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

/// How process `pid` was started: its arguments and the value of its
/// environment's `variable`. `None` when it is gone.
pub fn launch(pid: u32, variable: &str) -> Option<(Vec<OsString>, Option<OsString>)> {
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        ProcessRefreshKind::new()
            .with_cmd(UpdateKind::Always)
            .with_environ(UpdateKind::Always),
    );
    let process = system.process(pid)?;
    let value = process.environ().iter().find_map(|entry| {
        let entry = entry.to_str()?;
        let (name, value) = entry.split_once('=')?;
        (name == variable).then(|| OsString::from(value))
    });
    Some((process.cmd().to_vec(), value))
}
