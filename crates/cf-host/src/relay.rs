//! A host reached from another computer, through ssh and nothing else: `cf4 relay`, run there by
//! ssh, joins its own input and output to that computer's host, byte for byte, both ways. No
//! listener is opened on the network: the person's ssh is the only way in.

use std::io;
use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

/// Copies what `from_a` reads into `to_b`, and what `from_b` reads into `to_a`, until one side
/// ends; then the other is told it has ended too, and nothing more is copied.
pub async fn splice<R1, W1, R2, W2>(mut from_a: R1, mut to_a: W1, mut from_b: R2, mut to_b: W2) -> io::Result<()>
where
    R1: AsyncRead + Unpin,
    W1: AsyncWrite + Unpin,
    R2: AsyncRead + Unpin,
    W2: AsyncWrite + Unpin,
{
    let a_to_b = async {
        tokio::io::copy(&mut from_a, &mut to_b).await?;
        to_b.shutdown().await
    };
    let b_to_a = async {
        tokio::io::copy(&mut from_b, &mut to_a).await?;
        to_a.shutdown().await
    };
    // Either way ending ends the relay: the window gone, or the host.
    tokio::select! {
        ended = a_to_b => ended,
        ended = b_to_a => ended,
    }
}

/// Spawns a dedicated OS thread to read `std::io::stdin()` into a bounded channel so closing the
/// host side terminates `relay_stdio` immediately without hanging Tokio's blocking pool (`RM-03`).
fn spawn_stdin_reader() -> tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>> {
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    let _ = std::thread::Builder::new().name("cf4-relay-stdin".into()).spawn(move || {
        use std::io::Read as _;
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let _ = tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });
    rx
}

/// This program's own input and output, joined to the host named by `socket` on this computer,
/// until either ends. Uses a detached OS stdin thread so host shutdown exits cleanly on macOS,
/// Linux, and Windows (`RM-03`).
pub async fn relay_stdio(socket: &Path) -> io::Result<()> {
    let host = crate::wire::connect(socket).await?;
    let (mut from_host, mut to_host) = tokio::io::split(host);
    let mut stdin_rx = spawn_stdin_reader();
    let mut stdout = tokio::io::stdout();

    let stdin_to_host = async {
        while let Some(chunk) = stdin_rx.recv().await {
            let bytes = chunk?;
            to_host.write_all(&bytes).await?;
        }
        to_host.shutdown().await
    };
    let host_to_stdout = async {
        tokio::io::copy(&mut from_host, &mut stdout).await?;
        stdout.flush().await
    };

    tokio::select! {
        ended = stdin_to_host => ended,
        ended = host_to_stdout => ended,
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn bytes_go_both_ways_whole_and_one_side_ending_ends_the_relay() {
        // The window's end, the relay in the middle, and the host's end.
        let (window, relay_a) = tokio::io::duplex(64);
        let (relay_b, host) = tokio::io::duplex(64);
        let (from_a, to_a) = tokio::io::split(relay_a);
        let (from_b, to_b) = tokio::io::split(relay_b);
        let relay = tokio::spawn(splice(from_a, to_a, from_b, to_b));

        let (mut window_read, mut window_write) = tokio::io::split(window);
        let (mut host_read, mut host_write) = tokio::io::split(host);
        // More than the pipes hold at once, in each way.
        let asked: Vec<u8> = (0..10_000u32).map(|n| u8::try_from(n % 251).unwrap()).collect();
        let answer: Vec<u8> = asked.iter().rev().copied().collect();
        let sent = asked.clone();
        let writer = tokio::spawn(async move { window_write.write_all(&sent).await.map(|()| window_write) });
        let mut got = vec![0; asked.len()];
        host_read.read_exact(&mut got).await.unwrap();
        assert_eq!(got, asked, "what the window wrote reached the host whole");
        let back = answer.clone();
        tokio::spawn(async move { host_write.write_all(&back).await.map(|()| host_write) });
        let mut heard = vec![0; answer.len()];
        window_read.read_exact(&mut heard).await.unwrap();
        assert_eq!(heard, answer, "what the host wrote reached the window whole");

        // The window ends: the relay ends, and the host is told so.
        let window_write = writer.await.unwrap().unwrap();
        drop(window_write);
        drop(window_read);
        tokio::time::timeout(std::time::Duration::from_secs(5), relay).await.unwrap().unwrap().unwrap();
        let mut rest = Vec::new();
        assert_eq!(host_read.read_to_end(&mut rest).await.unwrap(), 0, "the host reads its end");
    }
}
