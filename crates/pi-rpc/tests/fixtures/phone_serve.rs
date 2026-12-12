#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetConsoleWindow() -> *mut std::ffi::c_void;
}

fn main() {
    assert_eq!(std::env::args().skip(1).collect::<Vec<_>>(), ["serve", "status", "--json"]);
    // SAFETY: GetConsoleWindow takes no arguments and only queries this process.
    let no_console = unsafe { GetConsoleWindow().is_null() };
    println!("{}|{}", std::env::current_dir().unwrap().display(), no_console);
}
