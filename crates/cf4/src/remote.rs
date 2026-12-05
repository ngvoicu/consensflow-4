//! A host on another computer, as if it were on this one: `cf4 remote <ssh host> -- <command>`
//! listens on a socket of this computer (in a folder only its user can open), and pipes each
//! connection to it through its own run of ssh, to the command named there: `cf4 relay` on that
//! computer, joined to its host. The window, or `cf4`, is pointed at the socket. Nothing listens
//! on the network: the person's ssh is the only way between the two.

use std::io;
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::thread;

use cf_process::Program;

/// Copies bytes between a Unix stream and a child pipe using plain `read`/`write_all` rather than
/// `io::copy`, avoiding Linux kernel `splice` quirks on `AF_UNIX` streams.
fn copy_stream(src: &mut impl io::Read, dst: &mut impl io::Write) -> io::Result<()> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        dst.write_all(&buf[..n])?;
    }
}

/// Serves `socket` until it cannot: each connection piped through its own run of `far`.
pub fn serve(socket: &Path, far: &Program) -> io::Result<()> {
    let listener = UnixListener::bind(socket)?;
    for stream in listener.incoming() {
        let stream = stream?;
        let far = far.clone();
        thread::spawn(move || {
            let _ = pipe_through(stream, &far);
        });
    }
    Ok(())
}

/// One connection, piped through a run of `far` both ways, until either ends; then the other
/// is ended too, and `far` with it.
pub fn pipe_through(stream: UnixStream, far: &Program) -> io::Result<()> {
    let mut child = far.spawn_piped()?;
    let (Some(mut to_far), Some(mut from_far)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::other("the program's input and output were not piped"));
    };
    let mut from_here = stream.try_clone()?;
    let mut to_here = stream;
    let up = thread::spawn(move || {
        let _ = copy_stream(&mut from_here, &mut to_far);
        // Its input ends: so does what it carries.
        drop(to_far);
    });
    let _ = copy_stream(&mut from_far, &mut to_here);
    let _ = to_here.shutdown(Shutdown::Both);
    let _ = child.kill();
    let _ = child.wait();
    let _ = up.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_connection_is_piped_through_the_program_both_ways_and_ends_with_it() {
        let (here, served) = UnixStream::pair().unwrap();
        // cat stands in for ssh and the relay: what goes in comes back.
        let piping = thread::spawn(move || pipe_through(served, &Program::new("/bin/cat")));
        let mut here_write = here.try_clone().unwrap();
        let sent: Vec<u8> = (0..100_000u32).map(|n| u8::try_from(n % 253).unwrap()).collect();
        let to_send = sent.clone();
        let writer = thread::spawn(move || here_write.write_all(&to_send).map(|()| here_write));
        let mut back = vec![0; sent.len()];
        let mut reader = here.try_clone().unwrap();
        reader.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        reader.read_exact(&mut back).unwrap();
        assert_eq!(back, sent);
        // This end stops writing: the program's input ends, it ends, and this end reads the end.
        let here_write = writer.join().unwrap().unwrap();
        here_write.shutdown(Shutdown::Write).unwrap();
        let mut rest = Vec::new();
        assert_eq!(reader.read_to_end(&mut rest).unwrap(), 0);
        piping.join().unwrap().unwrap();
    }
}
