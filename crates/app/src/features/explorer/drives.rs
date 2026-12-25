//! This computer's drives, which the explorer lists under This PC on
//! Windows. They are read from the system's drive mask, never by touching
//! each letter: a disconnected network drive can hang a read.

use std::path::PathBuf;

/// The roots (`C:\`) of the drives set in `mask`, `GetLogicalDrives`'
/// bitmask: bit 0 is A, bit 25 Z.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn roots(mask: u32) -> Vec<PathBuf> {
    (0..26u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| PathBuf::from(format!("{}:\\", char::from(b'A' + bit))))
        .collect()
}

/// The drive letter, upper case, of `path` when it is a drive's root
/// (`C:\`, `d:/`, or verbatim `\\?\C:\`): read from the text alone, never
/// by touching the drive. A share's root (`\\server\share\`, verbatim
/// `\\?\UNC\server\share\`) is none.
pub(super) fn root_letter(path: &str) -> Option<char> {
    let path = path
        .strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix("//?/"))
        .unwrap_or(path);
    match path.as_bytes() {
        [letter, b':', b'\\' | b'/'] if letter.is_ascii_alphabetic() => {
            Some(char::from(letter.to_ascii_uppercase()))
        }
        _ => None,
    }
}

/// Reads this computer's drives when This PC shows: on Windows only.
pub(super) type Drives = Box<dyn Fn() -> Vec<PathBuf>>;

#[cfg(windows)]
pub(super) fn local() -> Option<Drives> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
    }
    // SAFETY: it takes no arguments and only returns a bitmask (0 on failure).
    Some(Box::new(|| roots(unsafe { GetLogicalDrives() })))
}

#[cfg(not(windows))]
pub(super) fn local() -> Option<Drives> {
    None
}
