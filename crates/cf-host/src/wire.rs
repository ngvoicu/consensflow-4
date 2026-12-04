//! The host's own connection on this computer: a Unix socket where there is one, and a named
//! pipe on Windows. Either is named by the socket's path, which the host is started with and
//! every `cf4` is handed; on Windows the pipe's name is made from that path, so the two ends
//! find each other by the same words.
//!
//! The host is told who is on the other end, as the system says: the process that connected.

use std::io;
use std::path::Path;

use tokio::io::{AsyncBufRead, AsyncBufReadExt as _};

/// Hard ceiling on a single NDJSON IPC line (16 MiB) so a runaway or malformed peer can never
/// exhaust host/client memory.
pub const MAX_IPC_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum size of an inbound client request line (1 MiB, `RM-01`/`RM-02`).
pub const MAX_REQUEST_LINE_BYTES: usize = cf_proto::MAX_FRAME_BYTES;

#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    Eof,
    Line(String),
    TooLong,
}

/// Reads one newline-terminated UTF-8 line up to `max_bytes`. If a line exceeds `max_bytes`,
/// returns `LineRead::TooLong` immediately without buffering unbounded data.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<LineRead> {
    buf.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(LineRead::Eof);
            }
            let text =
                String::from_utf8(std::mem::take(buf)).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(LineRead::Line(text));
        }
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            let take = nl + 1;
            if buf.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                buf.clear();
                return Ok(LineRead::TooLong);
            }
            buf.extend_from_slice(&available[..nl]);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            reader.consume(take);
            let text =
                String::from_utf8(std::mem::take(buf)).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(LineRead::Line(text));
        }
        let len = available.len();
        if buf.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            buf.clear();
            return Ok(LineRead::TooLong);
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

/// The named pipe a path stands for on Windows: `\\.\pipe\consensflow4-` and a hash of the
/// path, written the same way however its slashes and letters were written. Defined on every
/// system so that it can be checked anywhere.
pub fn pipe_name(path: &Path) -> String {
    let words = path.to_string_lossy().replace('/', "\\").to_lowercase();
    // FNV-1a, 64 bits: the same on every build of the host and of `cf4`.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in words.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!(r"\\.\pipe\consensflow4-{hash:016x}")
}

#[cfg(unix)]
mod system {
    use std::io;
    use std::path::Path;

    use tokio::net::{UnixListener, UnixStream};

    /// One connection, as the host accepted it.
    pub type Accepted = UnixStream;
    /// One connection, as a client made it.
    pub type Connected = UnixStream;

    pub struct Listener(UnixListener);

    impl Listener {
        pub fn bind(path: &Path) -> io::Result<Self> {
            use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
            if let Some(parent) = path.parent() {
                let mut builder = std::fs::DirBuilder::new();
                builder.recursive(true).mode(0o700);
                builder.create(parent)?;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
            let listener = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self(listener))
        }

        /// The next connection, verifying same-UID peer credentials on Unix and returning the
        /// connecting process's PID when available.
        pub async fn accept(&mut self) -> io::Result<(Accepted, Option<u32>)> {
            let (stream, _) = self.0.accept().await?;
            // A client closing immediately after connect can make `peer_cred()` fail with
            // ENOTCONN/EINVAL on macOS; treat that as a transient per-connection abort rather
            // than a fatal listener error.
            let cred = stream.peer_cred().map_err(|err| {
                io::Error::new(io::ErrorKind::ConnectionAborted, format!("peer closed before cred check: {err}"))
            })?;
            let expected_uid = rustix::process::geteuid().as_raw();
            if cred.uid() != expected_uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing IPC peer with uid {} (expected {expected_uid})", cred.uid()),
                ));
            }
            let peer = cred.pid().and_then(|pid| u32::try_from(pid).ok());
            Ok((stream, peer))
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Connected> {
        UnixStream::connect(path).await
    }
}

#[cfg(windows)]
mod system {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::time::Duration;

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};

    use super::pipe_name;

    pub type Accepted = NamedPipeServer;
    pub type Connected = NamedPipeClient;

    /// The pipe's name, and the instance the next client will connect to. A pipe is one
    /// connection: a new instance is made for the next as each one is taken.
    pub struct Listener {
        name: String,
        next: NamedPipeServer,
    }

    fn instance(name: &str, first: bool) -> io::Result<NamedPipeServer> {
        use std::ffi::c_void;
        use std::ptr;

        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

        // Protected DACL: Generic All only for Creator/Owner Rights (OW), SYSTEM (SY), and
        // Built-in Administrators (BA). Denies other local users on shared Windows machines.
        let sddl: Vec<u16> = "D:P(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)\0".encode_utf16().collect();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `sddl` is a NUL-terminated UTF-16 string and `sd` is an out-pointer valid for
        // this call; on success Windows allocates `sd` which we free via `LocalFree` below.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        // SAFETY: `attrs` and `sd` stay live and valid throughout `create_with_security_attributes_raw`.
        let created = unsafe {
            ServerOptions::new()
                // A host made the first instance: another host on the same name is refused.
                .first_pipe_instance(first)
                // Only this computer's own programs.
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, (&mut attrs as *mut SECURITY_ATTRIBUTES).cast::<c_void>())
        };
        // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
        // and is no longer referenced after pipe creation returns.
        unsafe {
            let _ = LocalFree(sd);
        }
        created
    }

    impl Listener {
        pub fn bind(path: &Path) -> io::Result<Self> {
            let name = pipe_name(path);
            let next = instance(&name, true)?;
            Ok(Self { name, next })
        }

        pub async fn accept(&mut self) -> io::Result<(Accepted, Option<u32>)> {
            self.next.connect().await?;
            let fresh = instance(&self.name, false)?;
            let connected = std::mem::replace(&mut self.next, fresh);
            let peer = client_process(&connected);
            Ok((connected, peer))
        }
    }

    /// The process at the other end of a pipe the host accepted.
    fn client_process(pipe: &NamedPipeServer) -> Option<u32> {
        let mut pid: u32 = 0;
        // SAFETY: the handle is the pipe's own and lives for this call; the number is
        // written into a local.
        let told =
            unsafe { windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) };
        (told != 0 && pid != 0).then_some(pid)
    }

    /// Every instance busy: the host is making the next one. Asked again for a moment.
    const ERROR_PIPE_BUSY: i32 = 231;

    pub async fn connect(path: &Path) -> io::Result<Connected> {
        let name = pipe_name(path);
        let mut tries = 0;
        loop {
            match ClientOptions::new().open(&name) {
                Err(busy) if busy.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 100 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                opened => return opened,
            }
        }
    }
}

pub use system::Connected;
pub(crate) use system::{Accepted, Listener};

/// A connection to the host named by `path`.
pub async fn connect(path: &Path) -> io::Result<Connected> {
    system::connect(path).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn a_path_names_one_pipe_however_its_slashes_and_letters_are_written() {
        let one = pipe_name(Path::new(r"C:\Users\Me\.consensflow4\host.sock"));
        assert_eq!(one, pipe_name(Path::new("c:/users/me/.consensflow4/host.sock")));
        assert!(one.starts_with(r"\\.\pipe\consensflow4-"), "{one}");
        assert_ne!(one, pipe_name(Path::new(r"C:\Users\Me\other\host.sock")));
    }

    #[tokio::test]
    async fn a_client_reaches_the_host_by_its_path_and_the_host_is_told_who_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("host.sock");
        let mut listener = Listener::bind(&path).unwrap();
        let client = tokio::spawn({
            let path = path.clone();
            async move {
                let stream = connect(&path).await.unwrap();
                let (read, mut write) = tokio::io::split(stream);
                write.write_all(b"hello\n").await.unwrap();
                let mut answer = String::new();
                BufReader::new(read).read_line(&mut answer).await.unwrap();
                answer
            }
        });
        let (stream, peer) = listener.accept().await.unwrap();
        assert_eq!(peer, Some(std::process::id()), "the host is told which process connected");
        let (read, mut write) = tokio::io::split(stream);
        let mut line = String::new();
        BufReader::new(read).read_line(&mut line).await.unwrap();
        assert_eq!(line, "hello\n");
        write.write_all(b"welcome\n").await.unwrap();
        assert_eq!(client.await.unwrap(), "welcome\n");

        // A second client is taken too: one connection does not use up the name.
        let second = tokio::spawn({
            let path = path.clone();
            async move { connect(&path).await.is_ok() }
        });
        let (_stream, _) = listener.accept().await.unwrap();
        assert!(second.await.unwrap());
    }

    #[test]
    fn a_second_host_cannot_take_a_name_a_live_host_holds() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("host.sock");
            let _first = Listener::bind(&path).unwrap();
            // On Unix the host's own lock refuses a second host first, and a socket file on
            // disk is replaced only by the host holding that lock; the pipe refuses by itself.
            if cfg!(windows) {
                assert!(Listener::bind(&path).is_err());
            }
        });
    }
}
