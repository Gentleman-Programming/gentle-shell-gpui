//! Bounded, read-only query of the local Tailscale Serve configuration.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ARGS: [&str; 3] = ["serve", "status", "--json"];
const LIMIT: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

/// Probe and verify synchronously. Call from a background executor, not a UI thread.
pub fn probe(verify: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let program = std::env::var_os("GENTLE_SHELL_TAILSCALE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::find_program("tailscale"))
        .or_else(|| {
            let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
            app.is_file().then_some(app)
        })?;
    // The Windows launcher changes the child's working directory. Resolve an
    // explicit relative path against our own directory before passing it on.
    #[cfg(windows)]
    let program = if program
        .parent()
        .is_some_and(|dir| !dir.as_os_str().is_empty())
    {
        std::path::absolute(program).ok()?
    } else {
        program
    };
    probe_with(
        |args| read_status(crate::command(program).args(args)),
        verify,
    )
}

/// Execute the status query through a caller-supplied runner and verify the response.
pub fn probe_with(
    run: impl FnOnce(&[&str]) -> Option<String>,
    verify: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    let status = run(&ARGS)?;
    (status.len() <= LIMIT).then(|| verify(&status)).flatten()
}

fn read_status(command: &mut Command) -> Option<String> {
    let deadline = Instant::now() + TIMEOUT;
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    crate::job::contain(&child);
    let result = (|| {
        let status = read_pipe(child.stdout.take()?, deadline)?;
        loop {
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if let Some(exit) = child.try_wait().ok()? {
                return exit.success().then_some(status);
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    })();
    if result.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

// Own the read end in this thread. Returning, including on timeout, closes it
// even if a descendant of the CLI still holds an inherited writer open.
fn read_pipe(mut pipe: impl ProbePipe, deadline: Instant) -> Option<String> {
    let mut output = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let limit = chunk.len().min(LIMIT + 1 - output.len());
        match pipe.read_ready(&mut chunk[..limit]) {
            Ok(0) => return String::from_utf8(output).ok(),
            Ok(n) => {
                output.extend_from_slice(&chunk[..n]);
                if output.len() > LIMIT {
                    return None;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(remaining.min(Duration::from_millis(10)));
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

trait ProbePipe {
    fn read_ready(&mut self, buffer: &mut [u8]) -> io::Result<usize>;
}

#[cfg(unix)]
impl<T: Read + std::os::fd::AsFd> ProbePipe for T {
    fn read_ready(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use std::os::fd::AsRawFd as _;
        let mut fd = libc::pollfd {
            fd: self.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialized pollfd is valid for this call. Only this
        // function owns the read end, so readable data cannot be consumed by
        // another reader between poll and read. HUP is also readable (EOF).
        match unsafe { libc::poll(&mut fd, 1, 0) } {
            -1 => Err(io::Error::last_os_error()),
            0 => Err(io::ErrorKind::WouldBlock.into()),
            _ if fd.revents & (libc::POLLIN | libc::POLLHUP) != 0 => self.read(buffer),
            _ => Err(io::Error::other("phone probe pipe is not readable")),
        }
    }
}

#[cfg(windows)]
impl<T: Read + std::os::windows::io::AsHandle> ProbePipe for T {
    fn read_ready(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, HANDLE};
        use windows::Win32::System::Pipes::PeekNamedPipe;

        let mut available = 0;
        let handle = HANDLE(self.as_handle().as_raw_handle());
        // SAFETY: the handle remains open via self, and the only written
        // pointer is to the initialized u32. Only this function reads the pipe.
        match unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) } {
            Ok(()) if available == 0 => Err(io::ErrorKind::WouldBlock.into()),
            Ok(()) => {
                let count = buffer.len().min(available as usize);
                self.read(&mut buffer[..count])
            }
            Err(err) if err.code() == ERROR_BROKEN_PIPE.to_hresult() => Ok(0),
            Err(err) => Err(io::Error::other(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Write};

    #[test]
    fn phone_serve_timeout_closes_reader_while_inherited_writer_is_open() {
        let (reader, mut inherited_writer) = io::pipe().unwrap();
        let deadline = Instant::now() + Duration::from_millis(50);
        assert_eq!(read_pipe(reader, deadline), None);
        assert_eq!(
            inherited_writer
                .write_all(b"still open")
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn phone_serve_reads_and_closes_normal_stdout() {
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"{}").unwrap();
        drop(writer);
        assert_eq!(
            read_pipe(reader, Instant::now() + TIMEOUT).as_deref(),
            Some("{}")
        );
    }
}
