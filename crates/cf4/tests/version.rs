#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `cf4 --version` and `cf4 -V` (`m-3480`): this cf4's version, exit 0, with no project and no
//! host; and the version of the host on the local socket beside it, as that host greets, when
//! one greets at once. Never a host started, nor a remote machine reached.

use std::io::Cursor;
use std::path::Path;
use std::time::{Duration, Instant};

use cf_base::env::Env;

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::MiniHost;

const CF4: &str = env!("CARGO_PKG_VERSION");

/// `cf4 <args>` on a home of its own under `home`, with `CF4_SOCKET` when given: its exit code,
/// what it printed, and what it said was wrong. Run apart from the test's runtime, as `cf4` runs
/// one of its own.
async fn cf4(home: &Path, socket: Option<&Path>, args: &[&str]) -> (u8, String, String) {
    let home = home.to_string_lossy().into_owned();
    let mut pairs = vec![("HOME", home.clone()), ("CONSENSFLOW4_HOME", home), ("PATH", "/usr/bin:/bin".to_owned())];
    if let Some(socket) = socket {
        pairs.push(("CF4_SOCKET", socket.to_string_lossy().into_owned()));
    }
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    tokio::task::spawn_blocking(move || {
        let env = Env::from_pairs(pairs.iter().map(|(name, value)| (*name, value.as_str())));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = cf4::run(&args, &env, Path::new("/"), &mut Cursor::new(Vec::new()), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn with_no_host_nor_project_it_says_its_own_version_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let began = Instant::now();
    for args in [&["--version"][..], &["-V"], &["--machine", "nowhere", "--version"]] {
        assert_eq!(cf4(tmp.path(), None, args).await, (0, format!("cf4 {CF4}\n"), String::new()), "{args:?}");
    }
    let (code, out, _) = cf4(tmp.path(), None, &["--json", "--version"]).await;
    assert_eq!(
        (code, serde_json::from_str::<serde_json::Value>(&out).unwrap()),
        (0, serde_json::json!({ "cf4_version": CF4, "host_version": null }))
    );
    assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
    // Nothing was started, nor made, in its home.
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    // Only alone: not an option of another command, nor a word of a text.
    let (code, _, err) = cf4(tmp.path(), None, &["say", "w1", "hello", "--version"]).await;
    assert!(code == 2 && err.contains("--version is not an option of cf4 say"), "{err}");
    let (code, _, err) = cf4(tmp.path(), None, &["-V", "extra"]).await;
    assert!(code == 2 && err.contains("takes nothing more"), "{err}");
}

#[tokio::test]
async fn with_the_host_running_it_says_both_versions() {
    let host = MiniHost::start().await;
    let (code, out, err) = host.run_cf4(&["--version"], &[], "").await;
    assert_eq!((code, out.as_str()), (0, format!("cf4 {CF4}\nhost {CF4}\n").as_str()), "{err}");
    let (code, out, _) = host.run_cf4(&["--json", "-V"], &[], "").await;
    assert_eq!(code, 0);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out).unwrap(),
        serde_json::json!({ "cf4_version": CF4, "host_version": CF4 })
    );
    host.stop().await;
}

/// A stand-in host on `socket` that answers each greeting with `greeting` (a `kind` and what
/// goes with it), or never answers when there is none.
#[cfg(unix)]
fn a_host_greeting_with(socket: &Path, greeting: Option<serde_json::Value>) {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let greeting = greeting.clone();
            tokio::spawn(async move {
                let (read, mut write) = tokio::io::split(stream);
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Some(greeting) = &greeting else { continue };
                    let asked: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let mut frame = serde_json::json!({ "frame": "response", "id": asked["id"] });
                    for (key, value) in greeting.as_object().unwrap() {
                        frame[key] = value.clone();
                    }
                    if write.write_all(format!("{frame}\n").as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
}

/// The host line is the host's own word, as it greets: a host of another version says its own,
/// and one of another protocol why it is refused (its version with it). A socket nobody answers
/// on is given up on at once: the version of cf4 alone.
#[cfg(unix)]
#[tokio::test]
async fn the_host_line_is_what_the_host_greets_with() {
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("other.sock");
    let hello = serde_json::json!({
        "kind": "hello",
        "protocol_version": cf_proto::PROTOCOL_VERSION,
        "min_protocol": cf_proto::MIN_PROTOCOL_VERSION,
        "max_protocol": cf_proto::PROTOCOL_VERSION,
        "host_version": "9.9.9-stub",
        "host_pid": 1,
    });
    a_host_greeting_with(&socket, Some(hello));
    assert_eq!(cf4(tmp.path(), Some(&socket), &["--version"]).await.1, format!("cf4 {CF4}\nhost 9.9.9-stub\n"));

    let socket = tmp.path().join("older.sock");
    let why = "expected protocol 1..=1, got 21..=21 (host_version 4.0.0-alpha.1)";
    a_host_greeting_with(
        &socket,
        Some(serde_json::json!({ "kind": "error", "code": "protocol-mismatch", "message": why })),
    );
    let (code, out, _) = cf4(tmp.path(), Some(&socket), &["--version"]).await;
    assert_eq!((code, out), (0, format!("cf4 {CF4}\nhost of another ConsensFlow 4: {why}\n")));
    let (_, out, _) = cf4(tmp.path(), Some(&socket), &["--json", "--version"]).await;
    let said: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(said, serde_json::json!({ "cf4_version": CF4, "host_version": null, "host_other_protocol": why }));

    let socket = tmp.path().join("silent.sock");
    a_host_greeting_with(&socket, None);
    let began = Instant::now();
    assert_eq!(cf4(tmp.path(), Some(&socket), &["--version"]).await, (0, format!("cf4 {CF4}\n"), String::new()));
    assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
}
