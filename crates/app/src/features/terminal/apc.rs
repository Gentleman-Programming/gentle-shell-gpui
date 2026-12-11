//! Keeps Kitty graphics APCs that carry their image inline (`t=d`) and drops
//! every other APC before the terminal engine parses it. Without this, a
//! program (or another machine's shell, through a relay) can make the engine
//! open a local file: the Kitty protocol's `t=f`, `t=t` and `t=s` media name a
//! path or a shared memory object, and the engine's reply tells the sender
//! whether that path exists.
//!
//! The filter is a state machine over the byte stream, so a sequence split
//! across output records is handled the same as one that arrives whole. A
//! dropped APC is never buffered and a kept one is streamed, so its size
//! costs nothing here.

use std::borrow::Cow;
use std::cell::UnsafeCell;
use std::io;
use std::rc::Rc;

use rio_vt::corcovado::{Poll, PollOpt, Ready, Token};
use rio_vt::teletypewriter::{ChildEvent, EventedPty, ProcessReadWrite, Pty, WinsizeBuilder};

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const ST: u8 = b'\\';
const APC: u8 = b'_';

/// The most read of an APC's control keys: a real one is under a hundred
/// bytes, and one that runs longer is dropped unparsed.
const MAX_CONTROL_BYTES: usize = 4096;

/// Where the filter is in the stream.
#[derive(Debug, Default, PartialEq, Eq)]
enum State {
    /// Outside any APC.
    #[default]
    Text,
    /// Inside an APC whose `t=` isn't known yet.
    Header,
    /// Inside an APC that is passed through.
    Keeping,
    /// Inside an APC that is discarded.
    Dropping,
}

/// Whether Kitty control keys carry their image inline: `t=d`, and no
/// `t=f`, `t=t` or `t=s` beside it.
fn keeps_inline_only(control: &[u8]) -> bool {
    let mut inline = false;
    for key in control.split(|&b| b == b',') {
        let Some(at) = key.iter().position(|&b| b == b'=') else {
            continue;
        };
        if key[..at] == *b"t" {
            if key[at + 1..] != *b"d" {
                return false;
            }
            inline = true;
        }
    }
    inline
}

/// Drops APCs that don't carry a Kitty image inline. Feed it every chunk of
/// a terminal's output, in order, and give the engine what `feed` returns.
#[derive(Debug, Default)]
pub(super) struct ApcFilter {
    state: State,
    /// The APC's start and control keys while they are read, so a kept one
    /// is emitted whole once its `t=` is known.
    header: Vec<u8>,
    /// An escape at the end of the last chunk, whose next byte says what
    /// it starts.
    held: Vec<u8>,
}

impl ApcFilter {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Filters one chunk of output. What it returns borrows the chunk when
    /// nothing was removed from it, and is valid until the next call.
    pub(super) fn feed<'a>(&mut self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        if self.held.is_empty() {
            if self.state == State::Text && !bytes.contains(&ESC) {
                return Cow::Borrowed(bytes);
            }
            return Cow::Owned(self.run(bytes));
        }
        let mut held = std::mem::take(&mut self.held);
        held.extend_from_slice(bytes);
        Cow::Owned(self.run(&held))
    }

    /// The state machine over a whole chunk.
    fn run(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(chunk.len());
        let mut rest = chunk;
        loop {
            match self.state {
                State::Text => {
                    let Some(at) = rest.iter().position(|&b| b == ESC) else {
                        out.extend_from_slice(rest);
                        return out;
                    };
                    out.extend_from_slice(&rest[..at]);
                    rest = &rest[at..];
                    match rest.get(1) {
                        // The next byte says what the escape starts.
                        None => {
                            self.held.push(ESC);
                            return out;
                        }
                        Some(&APC) => {
                            self.state = State::Header;
                            self.header = vec![ESC, APC];
                            rest = &rest[2..];
                        }
                        Some(_) => {
                            out.push(ESC);
                            rest = &rest[1..];
                        }
                    }
                }
                State::Header | State::Keeping | State::Dropping => {
                    let Some(at) = rest.iter().position(|&b| b == ESC || b == BEL) else {
                        self.absorb(&mut out, rest);
                        return out;
                    };
                    self.absorb(&mut out, &rest[..at]);
                    match rest[at] {
                        BEL => {
                            self.finish(&mut out, &[BEL]);
                            rest = &rest[at + 1..];
                        }
                        _ => match rest.get(at + 1) {
                            // The APC's terminator, swallowed with its escape.
                            Some(&ST) => {
                                self.finish(&mut out, &[ESC, ST]);
                                rest = &rest[at + 2..];
                            }
                            // Whether it terminated the APC is read with the
                            // next chunk.
                            None => {
                                self.held.push(ESC);
                                return out;
                            }
                            // Another escape ends the APC, and the sequence
                            // it starts is the stream's again.
                            Some(_) => {
                                self.finish(&mut out, &[]);
                                rest = &rest[at..];
                            }
                        },
                    }
                }
            }
        }
    }

    /// Takes the APC's bytes that don't end it.
    fn absorb(&mut self, out: &mut Vec<u8>, bytes: &[u8]) {
        match self.state {
            State::Keeping => out.extend_from_slice(bytes),
            State::Dropping => {}
            State::Header => {
                let Some(at) = bytes.iter().position(|&b| b == b';') else {
                    if self.header.len() + bytes.len() > MAX_CONTROL_BYTES {
                        self.discard();
                    } else {
                        self.header.extend_from_slice(bytes);
                    }
                    return;
                };
                self.header.extend_from_slice(&bytes[..at]);
                if self.header.len() > MAX_CONTROL_BYTES {
                    self.discard();
                } else if keeps_inline_only(&self.header[2..]) {
                    self.state = State::Keeping;
                    out.append(&mut self.header);
                    out.push(b';');
                    out.extend_from_slice(&bytes[at + 1..]);
                } else {
                    self.discard();
                }
            }
            State::Text => unreachable!("text is not inside an APC"),
        }
    }

    /// Ends the APC, emitting `terminator` when it was kept.
    fn finish(&mut self, out: &mut Vec<u8>, terminator: &[u8]) {
        let kept = match self.state {
            State::Keeping => true,
            State::Header => keeps_inline_only(&self.header[2..]),
            State::Dropping | State::Text => false,
        };
        if kept {
            if self.state == State::Header {
                out.append(&mut self.header);
            }
            out.extend_from_slice(terminator);
        }
        self.state = State::Text;
        self.header = Vec::new();
    }

    fn discard(&mut self) {
        self.state = State::Dropping;
        self.header = Vec::new();
    }
}

/// A local PTY whose output reaches the engine's I/O loop through the
/// filter. The engine owns that loop and reads the PTY on its own thread,
/// so the PTY is wrapped instead of the loop; everything but the reading
/// is passed on to the PTY as it was.
///
/// The handles are reference-counted because the loop asks for the reader
/// and the rest of the PTY separately, and the PTY sits in an unsafe cell
/// because the loop holds `&mut` references the wrapper's methods return.
/// The loop calls one method at a time on one thread, so nothing overlaps.
/// The handles are created, moved into the engine thread and dropped there
/// as one unit, never shared between threads, which is what makes the `Send`
/// below sound.
pub(super) struct FilteredPty {
    pty: Rc<UnsafeCell<Pty>>,
    reader: ApcReader,
}

// SAFETY: see the type's documentation: the two handles to the PTY are
// moved together to the thread that owns them until they are dropped.
unsafe impl Send for FilteredPty {}

impl FilteredPty {
    pub(super) fn new(pty: Pty) -> Self {
        let pty = Rc::new(UnsafeCell::new(pty));
        Self {
            reader: ApcReader {
                pty: pty.clone(),
                filter: ApcFilter::new(),
            },
            pty,
        }
    }

    // SAFETY: the engine's loop calls the PTY's methods one at a time.
    fn pty(&self) -> &Pty {
        unsafe { &*self.pty.get() }
    }

    // SAFETY: as `pty`, and this takes the wrapper exclusively.
    fn pty_mut(&mut self) -> &mut Pty {
        unsafe { &mut *self.pty.get() }
    }
}

impl ProcessReadWrite for FilteredPty {
    type Reader = ApcReader;
    type Writer = <Pty as ProcessReadWrite>::Writer;

    fn reader(&mut self) -> &mut Self::Reader {
        &mut self.reader
    }

    fn read_token(&self) -> Token {
        self.pty().read_token()
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.pty_mut().writer()
    }

    fn write_token(&self) -> Token {
        self.pty().write_token()
    }

    fn set_winsize(&mut self, size: WinsizeBuilder) -> Result<(), io::Error> {
        self.pty_mut().set_winsize(size)
    }

    fn register(
        &mut self,
        poll: &Poll,
        token: &mut dyn Iterator<Item = Token>,
        interest: Ready,
        poll_opts: PollOpt,
    ) -> io::Result<()> {
        self.pty_mut().register(poll, token, interest, poll_opts)
    }

    fn reregister(&mut self, poll: &Poll, interest: Ready, poll_opts: PollOpt) -> io::Result<()> {
        self.pty_mut().reregister(poll, interest, poll_opts)
    }

    fn deregister(&mut self, poll: &Poll) -> io::Result<()> {
        self.pty_mut().deregister(poll)
    }
}

impl EventedPty for FilteredPty {
    // Not overridden: the PTY's own shutdown ends its child.
    fn child_event_token(&self) -> Token {
        self.pty().child_event_token()
    }

    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.pty_mut().next_child_event()
    }
}

/// What the engine's I/O loop reads a local PTY through.
pub(super) struct ApcReader {
    pty: Rc<UnsafeCell<Pty>>,
    filter: ApcFilter,
}

impl io::Read for ApcReader {
    /// Reads the PTY into `buf` and gives what the filter keeps of it. A
    /// read that the filter empties is followed by another, so `Ok(0)` and
    /// errors (a closed PTY, or nothing to read yet) are always the PTY's
    /// own.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            // SAFETY: the loop reads through this alone, one call at a time.
            let pty = unsafe { &mut *self.pty.get() };
            let got = pty.reader().read(buf)?;
            if got == 0 {
                return Ok(0);
            }
            match self.filter.feed(&buf[..got]) {
                Cow::Borrowed(_) => return Ok(got),
                Cow::Owned(kept) if kept.is_empty() => {}
                // What was kept never exceeds what was read since the
                // filter's held bytes came from an earlier read of the same
                // buffer.
                Cow::Owned(kept) => {
                    buf[..kept.len()].copy_from_slice(&kept);
                    return Ok(kept.len());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kitty(control: &str, payload: &str) -> String {
        format!("\x1b_G{control};{payload}\x1b\\")
    }

    #[test]
    fn text_without_an_apc_passes_unchanged() {
        let mut filter = ApcFilter::new();
        assert!(matches!(filter.feed(b"hello red"), Cow::Borrowed(_)));
        assert_eq!(
            filter.feed(b"hello \x1b[31mred"),
            b"hello \x1b[31mred".as_slice()
        );
    }

    #[test]
    fn apcs_that_name_a_file_or_memory_are_dropped() {
        for control in ["a=t,t=f,f=32,s=1,v=1", "t=t", "t=s", "a=t,t=f,t=d"] {
            let mut filter = ApcFilter::new();
            let apc = format!("\x1b_G{control};/etc/passwd\x07");
            assert_eq!(filter.feed(apc.as_bytes()), b"".as_slice(), "{control}");
            assert_eq!(filter.feed(b"after"), b"after".as_slice());
        }
    }

    #[test]
    fn an_inline_image_passes_whole_with_its_terminator() {
        let mut filter = ApcFilter::new();
        let apc = kitty("a=T,f=32,s=1,v=1,t=d", "AAAA");
        assert_eq!(filter.feed(apc.as_bytes()), apc.as_bytes());
        let bel = "\x1b_Ga=t,t=d,i=31,d=I\x07".to_string();
        assert_eq!(filter.feed(bel.as_bytes()), bel.as_bytes());
    }

    #[test]
    fn other_apcs_are_dropped() {
        let mut filter = ApcFilter::new();
        assert_eq!(filter.feed(b"\x1b_foo\x1b\\x"), b"x".as_slice());
    }

    #[test]
    fn a_sequence_split_across_chunks_is_filtered_like_a_whole_one() {
        let apc = format!("a{}b", kitty("a=t,t=f,f=32", "/tmp/x"));
        for split in 1..apc.len() {
            let mut filter = ApcFilter::new();
            let (head, tail) = apc.as_bytes().split_at(split);
            let out = [
                filter.feed(head).into_owned(),
                filter.feed(tail).into_owned(),
            ]
            .concat();
            assert_eq!(out, b"ab", "split at {split}");
        }
    }

    #[test]
    fn an_escape_that_ends_the_chunk_alone_is_kept_for_the_next() {
        let mut filter = ApcFilter::new();
        assert_eq!(filter.feed(b"hi\x1b"), b"hi".as_slice());
        assert_eq!(filter.feed(b"[2J"), b"\x1b[2J".as_slice());
        assert_eq!(filter.state, State::Text);
        assert!(filter.held.is_empty());
    }

    #[test]
    fn an_unterminated_apc_is_dropped_and_holds_nothing_back() {
        let mut filter = ApcFilter::new();
        assert_eq!(filter.feed(b"\x1b_Gt=f,f=100;/etc"), b"".as_slice());
        assert_eq!(filter.feed(&[b'a'; 10_000]), b"".as_slice());
        assert!(filter.header.is_empty());
        assert_eq!(filter.state, State::Dropping);
    }

    #[test]
    fn control_keys_longer_than_any_real_ones_are_dropped() {
        let mut filter = ApcFilter::new();
        let mut bytes = b"\x1b_G".to_vec();
        bytes.extend(std::iter::repeat_n(b'k', MAX_CONTROL_BYTES + 1));
        bytes.extend_from_slice(b";AAAA\x1b\\x");
        assert_eq!(filter.feed(&bytes), b"x".as_slice());
    }
}
