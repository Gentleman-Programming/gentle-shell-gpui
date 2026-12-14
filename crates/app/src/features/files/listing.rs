//! One directory level of the project tree, honoring `.gitignore` unless
//! ignored entries are asked for: the listing a server also lists its
//! machine with for a remote tab (`pi_rpc::remote::relay::listing`).
//! Blocking I/O: call off the UI thread.

pub use pi_rpc::remote::relay::listing::{Entry, list_dir};
