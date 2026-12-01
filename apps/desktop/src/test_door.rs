//! A door for tests into the window's own page, built only with the `test-door` feature, which
//! no build the person runs has (`scripts/app.sh` builds without it). It opens only when
//! `CF4_TEST_DOOR` names a socket: each line written there is a piece of script, run in the
//! window's page as it is; its value (or why it failed) comes back as one line of JSON. A test
//! drives the built window with it through the page's own buttons, fields and terminals
//! (`scripts/mac-app/page-helpers.js`, `scripts/app-run.sh`), without the person's pointer,
//! keyboard or screen. ConsensFlow 3 tests its page in a browser and judges its product through
//! processes, files and HTTP; driving the built window itself is new here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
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

/// Opens the door at `path`, for as long as the window runs.
pub fn open(app: AppHandle, door: Arc<Door>, path: PathBuf) {
    tauri::async_runtime::spawn(async move {
        let _ = std::fs::remove_file(&path);
        let Ok(listener) = UnixListener::bind(&path) else {
            return;
        };
        while let Ok((stream, _)) = listener.accept().await {
            let (app, door) = (app.clone(), Arc::clone(&door));
            tauri::async_runtime::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let said = match serde_json::from_str::<Asked>(&line) {
                        Ok(asked) => run(&app, &door, &asked.js).await,
                        Err(why) => Said { ok: false, value: format!("not a line of {{\"js\": …}}: {why}") },
                    };
                    let mut out = serde_json::to_string(&said).unwrap_or_default();
                    out.push('\n');
                    if write.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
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
