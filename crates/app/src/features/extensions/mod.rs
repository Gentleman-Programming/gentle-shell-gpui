//! User extensions (docs/adr/0005-user-extensions.md): JavaScript packages
//! that each run on their own thread and reach the app only through
//! generic, bounded surfaces. [`runtime`] runs one extension.

// The host integration (registry, notices, palette, canvas overlay) is the
// caller; until it lands only the tests use the runtime.
#![allow(dead_code)]

mod clock;
pub mod runtime;
