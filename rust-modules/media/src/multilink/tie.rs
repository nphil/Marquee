//! **A range connection's socket tied to its link.**
//!
//! The TV's kernel picks the way out by destination alone, so a socket bound to one link's address
//! can still leave over another. Tying it to the device (`SO_BINDTODEVICE`) needs root, which the
//! LumaTV helper has: the active state names its socket (`linkSocket`), and each new connection's
//! still unconnected TCP socket is handed to it with `LINK1 <interface>\n` (`SCM_RIGHTS`, one
//! `sendmsg`). The answer, read to its end, is `OK\n` or `NO <reason>\n`. Without an `OK` the
//! connection is made as it would be without this, with its source address bound.

use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use plx_base::eventlog::log;

/// Either side waits this long for the other: one write and one read on the same machine.
const PATIENCE: Duration = Duration::from_millis(500);
#[cfg(target_os = "linux")]
const SEND_FLAGS: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(not(target_os = "linux"))]
const SEND_FLAGS: libc::c_int = 0;

/// The helper's socket and the link one source address's connections are tied to.
pub struct Tie {
    pub helper: PathBuf,
    pub interface: String,
    /// The helper gave no answer: it is not asked again, so it cannot cost every connection the wait.
    silent: AtomicBool,
    /// The last outcome logged: a line is written only when it changes.
    told: Mutex<String>,
}

impl Tie {
    pub fn new(helper: &str, interface: &str) -> Tie {
        Tie { helper: helper.into(), interface: interface.to_owned(), silent: AtomicBool::new(false), told: Mutex::new(String::new()) }
    }

    /// Have the helper tie `socket`, TCP and not yet connected. Every failure leaves the socket as
    /// it was.
    pub fn apply(&self, socket: RawFd) {
        if self.silent.load(Ordering::Relaxed) {
            return;
        }
        let outcome = match UnixStream::connect(&self.helper).and_then(|stream| exchange(stream, socket, &self.interface)) {
            Ok(Ok(())) => "tied".to_owned(),
            Ok(Err(why)) => format!("not tied ({why})"),
            Err(e) => {
                self.silent.store(true, Ordering::Relaxed);
                format!("not tied (no answer: {})", e.kind())
            }
        };
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        if *told != outcome {
            log(&format!("multilink: {} socket {outcome}", self.interface));
            *told = outcome;
        }
    }
}

/// One request on a connected `stream`: `Ok(Err(reason))` when the helper refused.
fn exchange(mut stream: UnixStream, socket: RawFd, interface: &str) -> io::Result<Result<(), String>> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    send(&stream, format!("LINK1 {interface}\n").as_bytes(), socket)?;
    let mut reply = String::new();
    (&mut stream).take(128).read_to_string(&mut reply)?;
    parse(&reply)
}

fn parse(reply: &str) -> io::Result<Result<(), String>> {
    if reply == "OK\n" {
        return Ok(Ok(()));
    }
    match reply.strip_prefix("NO ").and_then(|why| why.strip_suffix('\n')) {
        Some(why) => Ok(Err(why.to_owned())),
        None => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// `data` and the descriptor `fd` in one message.
fn send(stream: &UnixStream, data: &[u8], fd: RawFd) -> io::Result<()> {
    const FD: u32 = std::mem::size_of::<RawFd>() as u32;
    let mut iov = libc::iovec { iov_base: data.as_ptr().cast_mut().cast(), iov_len: data.len() };
    // Aligned for a `cmsghdr`, and larger than `CMSG_SPACE` of one descriptor.
    let mut control = [0u64; 4];
    // SAFETY: the header points at the live iovec and control buffer for the length of the call.
    let sent = unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &raw mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(FD) as _;
        let head = libc::CMSG_FIRSTHDR(&raw const message);
        (*head).cmsg_level = libc::SOL_SOCKET;
        (*head).cmsg_type = libc::SCM_RIGHTS;
        (*head).cmsg_len = libc::CMSG_LEN(FD) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(head).cast::<RawFd>(), fd);
        libc::sendmsg(stream.as_raw_fd(), &raw const message, SEND_FLAGS)
    };
    match usize::try_from(sent) {
        Ok(n) if n == data.len() => Ok(()),
        Ok(_) => Err(io::ErrorKind::WriteZero.into()),
        Err(_) => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// The helper's end of a pair: the request and whether a descriptor came with it, answered
    /// with `reply`.
    fn helper(end: UnixStream, reply: &'static [u8]) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
        std::thread::spawn(move || {
            let mut data = [0u8; 64];
            let mut iov = libc::iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
            let mut control = [0u64; 8];
            // SAFETY: the header points at the live iovec and control buffer; the one received
            // descriptor is closed.
            let (got, attached) = unsafe {
                let mut message: libc::msghdr = std::mem::zeroed();
                message.msg_iov = &raw mut iov;
                message.msg_iovlen = 1;
                message.msg_control = control.as_mut_ptr().cast();
                message.msg_controllen = std::mem::size_of_val(&control) as _;
                let got = libc::recvmsg(end.as_raw_fd(), &raw mut message, 0);
                let head = libc::CMSG_FIRSTHDR(&raw const message);
                let attached = !head.is_null() && (*head).cmsg_type == libc::SCM_RIGHTS;
                if attached {
                    libc::close(std::ptr::read_unaligned(libc::CMSG_DATA(head).cast::<RawFd>()));
                }
                (got, attached)
            };
            (&end).write_all(reply).unwrap();
            (data[..got.max(0) as usize].to_vec(), attached)
        })
    }

    fn ask(reply: &'static [u8]) -> (io::Result<Result<(), String>>, Vec<u8>, bool) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let answered = helper(theirs, reply);
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let outcome = exchange(ours, socket.as_raw_fd(), "wlan0");
        let (request, attached) = answered.join().unwrap();
        (outcome, request, attached)
    }

    #[test]
    fn the_request_is_one_line_with_the_socket_attached_and_the_answer_is_ok_or_a_reason() {
        let (outcome, request, attached) = ask(b"OK\n");
        assert_eq!(outcome.unwrap(), Ok(()));
        assert_eq!(request, b"LINK1 wlan0\n");
        assert!(attached);
        assert_eq!(ask(b"NO not an offered link\n").0.unwrap(), Err("not an offered link".to_owned()));
        assert!(ask(b"").0.is_err(), "a helper that closes without answering is not an OK");
        assert!(ask(b"OKAY\n").0.is_err());
    }

    #[test]
    fn an_absent_helper_leaves_the_socket_alone_and_is_not_asked_again() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let tie = Tie::new("/nonexistent/lumatv-link.sock", "eth0");
        tie.apply(socket.as_raw_fd());
        assert!(tie.silent.load(Ordering::Relaxed));
        socket.set_nonblocking(true).unwrap();
        assert_eq!(socket.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock, "still a working socket");
    }
}
