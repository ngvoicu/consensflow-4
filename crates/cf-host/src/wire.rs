//! The host's own connection on this computer: a Unix socket where there is one, and a named
//! pipe on Windows. Either is named by the socket's path, which the host is started with and
//! every `cf4` is handed; on Windows the pipe's name is made from that path, so the two ends
//! find each other by the same words.
//!
//! The host is told who is on the other end, as the system says: the process that connected.

use std::io;
use std::path::Path;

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
            UnixListener::bind(path).map(Self)
        }

        /// The next connection, and the number of the process that made it when the system
        /// says.
        pub async fn accept(&mut self) -> io::Result<(Accepted, Option<u32>)> {
            let (stream, _) = self.0.accept().await?;
            let peer = stream
                .peer_cred()
                .ok()
                .and_then(|cred| cred.pid())
                .and_then(|pid| u32::try_from(pid).ok());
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
        ServerOptions::new()
            // A host made the first instance: another host on the same name is refused.
            .first_pipe_instance(first)
            // Only this computer's own programs.
            .reject_remote_clients(true)
            .create(name)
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
        let told = unsafe {
            windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid)
        };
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

pub(crate) use system::{Accepted, Connected, Listener};

/// A connection to the host named by `path`.
pub(crate) async fn connect(path: &Path) -> io::Result<Connected> {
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
