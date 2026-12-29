//! The pages the owner's projects serve on this machine.

/// A web server of one of this machine's projects, as the phone may see it:
/// no process, folder nor command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// Its project's name.
    pub project: String,
    /// What it runs, by its short name (`vite`), when that is known.
    pub command: Option<String>,
    pub port: u16,
}
