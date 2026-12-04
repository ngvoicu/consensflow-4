//! The ConsensFlow 4 window's shell: one connection to the host, handed to the window's pages
//! as they ask for it. No rule of the board's lives here: the pages ask the host, through
//! this, exactly what `cf4` asks. The one thing of the system's it does for them is ask the
//! person for a folder.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use cf_base::env::Env;
use cf_host::HostClient;
use cf_proto::{HostEvent, HostRequest, HostResponse};
use serde::Serialize;
use tauri::ipc::Channel;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Mutex;

#[cfg(feature = "test-door")]
mod test_door;

/// What the shell tells the pages without being asked.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum FromHost {
    /// Something the host said by itself, in the order it said it.
    Event { event: HostEvent },
    /// Some of what the host said was missed here: whatever the pages show is asked for
    /// again.
    Behind,
    /// The host is gone. Nothing more comes until the pages ask to be connected again.
    Gone,
}

/// Where the host is, and the one connection to it.
struct Shell {
    socket: PathBuf,
    /// The host's own program, to start one when none answers; `None` when not known.
    host_program: Option<PathBuf>,
    /// The window's environment, whose login shell the host is started with.
    env: Env,
    /// Serializes concurrent `host_connect` invocations so reconnects never double-spawn `cf-host` (`ARCH-28`).
    connect_lock: Mutex<()>,
    client: Mutex<Option<Arc<HostClient>>>,
    /// Active event-pump task handle; aborted before spawning a replacement pump (`ARCH-28`).
    pump: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

/// What the pages are told of the shell itself, for a page that says why nothing is shown.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShellFacts {
    socket: String,
    can_start_host: bool,
}

#[tauri::command]
fn shell_facts(shell: tauri::State<'_, Shell>) -> ShellFacts {
    ShellFacts { socket: shell.socket.to_string_lossy().into_owned(), can_start_host: shell.host_program.is_some() }
}

/// The host's program in `dir`, by its name with the system's own ending for a program
/// (`exe_suffix`: `.exe` on Windows, none elsewhere).
fn host_beside(dir: &Path, exe_suffix: &str) -> Option<PathBuf> {
    let beside = dir.join(format!("cf-host{exe_suffix}"));
    beside.is_file().then_some(beside)
}

/// Opens `<cf_home>/logs/host-stderr.log` for desktop-spawned `cf-host` stderr, truncating
/// when it grows past 1 MiB so host crash/startup output is preserved without unbounded growth (`ARCH-10`).
fn host_stderr_stdio(env: &Env) -> std::process::Stdio {
    let Some(home) = env.cf_home() else {
        return std::process::Stdio::null();
    };
    let path = cf_host::log::host_stderr_path(&home);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    cf_host::log::open_private_log(&path).map(std::process::Stdio::from).unwrap_or_else(|_| std::process::Stdio::null())
}

/// Starts the host as a program of its own, which goes on when the window is closed, with the
/// environment of the person's login shell over the window's (`cf_host::login`), as a terminal
/// has it: the Finder gives an app the PATH `/usr/bin:/bin:/usr/sbin:/sbin` and little else.
#[allow(clippy::disallowed_methods, reason = "the host is started to outlive this program, not run to its end")]
fn start_host(program: &PathBuf, socket: &PathBuf, env: &Env, login: &cf_host::login::Login) -> Result<(), String> {
    if let Some(said) = &login.unanswered {
        let _ = writeln!(std::io::stderr(), "consensflow4: {said}");
    }
    let mut command = std::process::Command::new(program);
    command.envs(login.given.iter().map(|(name, value)| (name, value)));
    command
        .arg("--socket")
        .arg(socket)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(host_stderr_stdio(env));
    #[cfg(unix)]
    {
        // A group of its own: what ends this window's group does not end the host.
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        // Detached background process with no flashing console window (`ARCH-28`).
        use std::os::windows::process::CommandExt as _;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command.spawn().map(|_| ()).map_err(|why| format!("the host ({}) could not be started: {why}", program.display()))
}

/// Connects to the host, starting one when none answers and this shell knows its program,
/// and sends everything the host says from then on into `events`. Answers with the host's
/// greeting.
#[tauri::command]
async fn host_connect(shell: tauri::State<'_, Shell>, events: Channel<FromHost>) -> Result<HostResponse, String> {
    let _connecting = shell.connect_lock.lock().await;
    let connect = || HostClient::connect(&shell.socket, "the window");
    let (client, hello) = match connect().await {
        Ok(pair) => pair,
        // A host of another ConsensFlow 4 holds the socket: another cannot be started beside it.
        Err(cf_host::ClientError::Protocol(why)) => {
            return Err(format!(
                "the host on {} is of another ConsensFlow 4 ({why}). Stop it with: cf4 host stop; \
                 then open this window again",
                shell.socket.display()
            ));
        }
        Err(first) => {
            let Some(program) = &shell.host_program else {
                return Err(format!(
                    "no host answers on {} ({first}), and this window does not know where \
                     the host's program is",
                    shell.socket.display()
                ));
            };
            let env = shell.env.clone();
            let login = tokio::task::spawn_blocking(move || cf_host::login::environment(&env, cf_host::login::LIMIT))
                .await
                .unwrap_or_default();
            start_host(program, &shell.socket, &shell.env, &login)?;
            let mut tries = 0;
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                match connect().await {
                    Ok(pair) => break pair,
                    Err(why) if tries >= 50 => {
                        return Err(format!(
                            "the host was started and does not answer on {}: {why}",
                            shell.socket.display()
                        ));
                    }
                    Err(_) => tries += 1,
                }
            }
        }
    };
    let client = Arc::new(client);
    let mut said = client.subscribe();
    *shell.client.lock().await = Some(Arc::clone(&client));
    let handle = tauri::async_runtime::spawn(async move {
        loop {
            let next = tokio::select! {
                got = said.recv() => match got {
                    Ok(event) => FromHost::Event { event },
                    Err(RecvError::Lagged(_)) => FromHost::Behind,
                    Err(RecvError::Closed) => FromHost::Gone,
                },
                () = client.closed() => FromHost::Gone,
            };
            let gone = matches!(next, FromHost::Gone);
            // A page that no longer listens ends this as well.
            if events.send(next).is_err() || gone {
                break;
            }
        }
    });
    if let Some(previous) = shell.pump.lock().await.replace(handle) {
        previous.abort();
    }
    Ok(hello)
}

/// One request to the host, and its answer.
#[tauri::command]
async fn host_request(shell: tauri::State<'_, Shell>, request: HostRequest) -> Result<HostResponse, String> {
    let client = shell.client.lock().await.clone();
    let Some(client) = client else {
        return Err("this window is not connected to the host".to_owned());
    };
    client.request(request).await.map_err(|why| why.to_string())
}

/// Asks the person for a folder with the system's own dialog, for a new project. Answers
/// with the folder's path, or nothing when they chose none. The dialog is the system's, and
/// this does not wait for it on the window's own thread.
#[tauri::command]
async fn choose_folder(app: tauri::AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt as _;
    let (chosen, answer) = tokio::sync::oneshot::channel();
    app.dialog().file().set_title("The project's folder").pick_folder(move |folder| {
        let _ = chosen.send(folder);
    });
    let folder = answer.await.ok().flatten()?;
    let path = folder.into_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

fn main() -> ExitCode {
    // The one read of the environment.
    let env = Env::from_process();
    let Some(socket) = env.path("CF4_SOCKET").or_else(|| env.cf_home().map(|home| home.join("host.sock"))) else {
        let _ = writeln!(std::io::stderr(), "consensflow4: no home folder is known (HOME or CONSENSFLOW4_HOME)");
        return ExitCode::FAILURE;
    };
    // The host's program: named, or the one beside this program.
    let host_program = env
        .path("CF4_HOST_BIN")
        .or_else(|| host_beside(std::env::current_exe().ok()?.parent()?, std::env::consts::EXE_SUFFIX));
    let shell = Shell {
        socket,
        host_program,
        env: env.clone(),
        connect_lock: Mutex::new(()),
        client: Mutex::new(None),
        pump: Mutex::new(None),
    };
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init()).manage(shell);
    // Only in a build for tests, and only when a socket (a named pipe on Windows) is named for it.
    #[cfg(feature = "test-door")]
    let builder = {
        let door = std::sync::Arc::new(test_door::Door::default());
        let at = env.path("CF4_TEST_DOOR");
        builder
            .manage(std::sync::Arc::clone(&door))
            .invoke_handler(tauri::generate_handler![
                shell_facts,
                host_connect,
                host_request,
                choose_folder,
                test_door::test_door_said
            ])
            .setup(move |app| {
                if let Some(at) = at {
                    test_door::open(app.handle().clone(), door, at);
                }
                Ok(())
            })
    };
    #[cfg(not(feature = "test-door"))]
    let builder =
        builder.invoke_handler(tauri::generate_handler![shell_facts, host_connect, host_request, choose_folder]);
    let ran = builder.run(tauri::generate_context!());
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "consensflow4: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hosts_program_beside_the_window_is_found_by_its_name_on_each_system() {
        let dir = std::env::temp_dir().join(format!("cf4-host-beside-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cf-host.exe"), b"").unwrap();
        // On Windows the program is cf-host.exe, beside cf-desktop.exe.
        assert_eq!(host_beside(&dir, ".exe"), Some(dir.join("cf-host.exe")));
        // Where a program has no ending, cf-host.exe is not it.
        assert_eq!(host_beside(&dir, ""), None);
        std::fs::write(dir.join("cf-host"), b"").unwrap();
        assert_eq!(host_beside(&dir, ""), Some(dir.join("cf-host")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
