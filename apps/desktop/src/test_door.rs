//! A door for tests into the window's own page, built only with the `test-door` feature, which
//! no build the person runs has (`scripts/app.sh` builds without it). It opens only when
//! `CF4_TEST_DOOR` names where: a Unix socket's path, or on Windows a named pipe
//! (`\\.\pipe\<name>`: only its own user and the machine's administrators may write to it, and
//! it refuses other machines). Each line written there is a piece of script, run in the window's
//! page as it is; its value (or why it failed) comes back as one line of JSON. A test drives the
//! built window with it through the page's own buttons, fields and terminals
//! (`scripts/live/mac-app/page-helpers.js`, `scripts/live/app-run.sh`), without the person's pointer,
//! keyboard or screen. ConsensFlow 3 tests its page in a browser and judges its product through
//! processes, files and HTTP; driving the built window itself is new here.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{oneshot, Mutex};

/// What waits for each piece of script's answer, by its number.
#[derive(Default)]
pub struct Door {
    waiting: Mutex<HashMap<u64, oneshot::Sender<Said>>>,
    next: AtomicU64,
}

/// A piece of script's answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Said {
    pub ok: bool,
    /// Its value as JSON, or why it failed.
    pub value: String,
}

#[derive(Debug, Deserialize)]
struct Asked {
    js: String,
}

/// The page hands back a piece of script's answer.
#[tauri::command]
pub async fn test_door_said(door: tauri::State<'_, Arc<Door>>, id: u64, ok: bool, value: String) -> Result<(), String> {
    if let Some(waiter) = door.waiting.lock().await.remove(&id) {
        let _ = waiter.send(Said { ok, value });
    }
    Ok(())
}

/// The script run for `js`: an async body whose value is handed back through the shell.
fn wrapped(id: u64, js: &str) -> String {
    format!(
        "(async () => {{ const back = (ok, value) => window.__TAURI_INTERNALS__.invoke('test_door_said', {{ id: {id}, ok, value }}); \
         try {{ const v = await (async () => {{ {js} }})(); await back(true, JSON.stringify(v === undefined ? null : v)); }} \
         catch (e) {{ await back(false, String(e && e.stack || e)); }} }})();"
    )
}

/// Answers each line read from `stream` with one line of JSON: what `run` made of a line of
/// `{"js": …}`, or why the line is not one. Ends when the stream does. The same on a Unix socket
/// and on a named pipe.
async fn serve<S, R, F>(stream: S, run: R)
where
    S: AsyncRead + AsyncWrite,
    R: Fn(String) -> F,
    F: Future<Output = Said>,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let said = match serde_json::from_str::<Asked>(&line) {
            Ok(asked) => run(asked.js).await,
            Err(why) => Said { ok: false, value: format!("not a line of {{\"js\": …}}: {why}") },
        };
        let mut out = serde_json::to_string(&said).unwrap_or_default();
        out.push('\n');
        if write.write_all(out.as_bytes()).await.is_err() || write.flush().await.is_err() {
            break;
        }
    }
}

type Answer = Pin<Box<dyn Future<Output = Said> + Send>>;

/// What a caller's line of script is answered with: run in the window's page.
fn runner(app: AppHandle, door: Arc<Door>) -> impl Fn(String) -> Answer {
    move |js| {
        let (app, door) = (app.clone(), Arc::clone(&door));
        Box::pin(async move { run(&app, &door, &js).await })
    }
}

/// Opens the door at the socket `path`, for as long as the window runs.
#[cfg(unix)]
pub fn open(app: AppHandle, door: Arc<Door>, path: PathBuf) {
    tauri::async_runtime::spawn(async move {
        let _ = std::fs::remove_file(&path);
        let Ok(listener) = tokio::net::UnixListener::bind(&path) else {
            return;
        };
        while let Ok((stream, _)) = listener.accept().await {
            tauri::async_runtime::spawn(serve(stream, runner(app.clone(), Arc::clone(&door))));
        }
    });
}

/// Opens the door at the named pipe `path` (`\\.\pipe\<name>`), for as long as the window
/// runs: one instance of the pipe waits for the next caller while each connected one is answered.
#[cfg(windows)]
pub fn open(app: AppHandle, door: Arc<Door>, path: PathBuf) {
    use tokio::net::windows::named_pipe::ServerOptions;
    tauri::async_runtime::spawn(async move {
        let name = path.into_os_string();
        let Ok(mut waiting) = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(&name)
        else {
            return;
        };
        loop {
            if waiting.connect().await.is_err() {
                return;
            }
            let Ok(next) = ServerOptions::new().reject_remote_clients(true).create(&name) else {
                return;
            };
            let connected = std::mem::replace(&mut waiting, next);
            tauri::async_runtime::spawn(serve(connected, runner(app.clone(), Arc::clone(&door))));
        }
    });
}

async fn run(app: &AppHandle, door: &Door, js: &str) -> Said {
    let Some(window) = app.get_webview_window("main") else {
        return Said { ok: false, value: "the window is not there".to_owned() };
    };
    let id = door.next.fetch_add(1, Ordering::Relaxed);
    let (tell, answer) = oneshot::channel();
    door.waiting.lock().await.insert(id, tell);
    if let Err(why) = window.eval(wrapped(id, js)) {
        door.waiting.lock().await.remove(&id);
        return Said { ok: false, value: format!("the script was not run: {why}") };
    }
    match tokio::time::timeout(Duration::from_secs(60), answer).await {
        Ok(Ok(said)) => said,
        _ => {
            door.waiting.lock().await.remove(&id);
            Said { ok: false, value: "no answer from the page within 60 s".to_owned() }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn each_line_is_answered_with_one_line_and_one_that_is_not_json_says_so() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (mine, theirs) = tokio::io::duplex(4096);
            let served =
                tokio::spawn(serve(theirs, |js: String| async move { Said { ok: true, value: format!("ran {js}") } }));
            let (read, mut write) = tokio::io::split(mine);
            let mut answers = BufReader::new(read).lines();
            // A caller on Windows ends its line with a carriage return too.
            write.write_all(b"{\"js\": \"return 1\"}\r\nnot json\n").await.unwrap();
            let within = Duration::from_secs(5);
            let first = tokio::time::timeout(within, answers.next_line()).await.expect("an answer to the first line");
            let first: Said = serde_json::from_str(&first.unwrap().unwrap()).unwrap();
            assert!(first.ok && first.value == "ran return 1", "{first:?}");
            let second = tokio::time::timeout(within, answers.next_line())
                .await
                .expect("an answer to the line that is not JSON");
            let second: Said = serde_json::from_str(&second.unwrap().unwrap()).unwrap();
            assert!(!second.ok && second.value.starts_with("not a line of {\"js\": …}"), "{second:?}");
            // The caller gone, it ends.
            drop(write);
            drop(answers);
            served.await.unwrap();
        });
    }

    #[test]
    fn the_script_run_hands_its_value_back_by_its_number() {
        let wrapped = wrapped(7, "return document.title");
        assert!(wrapped.contains("invoke('test_door_said', { id: 7, ok, value })"), "{wrapped}");
        assert!(wrapped.contains("(async () => { return document.title })()"), "{wrapped}");
    }
}
