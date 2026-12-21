//! The ConsensFlow 4 window's shell: one active host connection at a time (either the local
//! `cf-host` or one saved remote SSH `cf-host` via a single persistent multiplexed `ssh -T`
//! session), handed to the window's pages as they ask for it (`RM-13`). No rule of the board's
//! lives here: the pages ask the host, through this, exactly what `cf4` asks.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cf_base::env::Env;
use cf_host::bootstrap::{BootstrapProgress, RemoteProbe};
use cf_host::desktop_feed::ProtocolRange;
use cf_host::machines::{proxy_socket_path, MachineProfile, MachineRegistry, MachineRunMode};
use cf_host::proxy::LocalCliProxy;
use cf_host::session::{
    ConnectionHealth, HelloOptions, HostHelloInfo, HostSession, SessionError, DEFAULT_HEARTBEAT_INTERVAL,
    DEFAULT_HEARTBEAT_MAX_MISSES,
};
use cf_host::ssh::SshConfig;
use cf_proto::{HostEvent, HostRequest, HostResponse};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{Emitter as _, Manager as _};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{watch, Mutex};

mod link;
mod machines;
#[cfg(feature = "test-door")]
mod test_door;
mod updates;

use updates::handoff::{self, LocalHostReadinessView, LocalHostStopped, ResumeNotice, WantedRelease};
use updates::manager::UpdateSnapshot;
use updates::UpdatesState;

use machines::{
    change_machine_run_mode, check_local_host_status, install_and_save_machine, local_host_launch_path,
    probe_remote_target, record_machine_seen, register_existing_machine, snapshot_machines, stop_local_host,
    update_saved_machine, InstallMachineArgs, InstallMachineOutcome, LocalHostStatus, MachinesState, UpdateHostOutcome,
};

/// What the shell tells the pages without being asked.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum FromHost {
    /// Something the host said by itself, in the order it said it.
    Event { event: Box<HostEvent> },
    /// Some of what the host said was missed here: whatever the pages show is asked for again.
    Behind,
    /// Active heartbeat liveness update (`connected`, `degraded`, `unreachable`, `RM-04`/`RM-13`).
    Health {
        status: String,
        #[serde(rename = "missedPongs")]
        missed_pongs: u32,
        #[serde(rename = "lastSeenMs")]
        last_seen_ms: i64,
    },
    /// The host is gone. Nothing more comes until the pages ask to be connected again.
    Gone,
}

/// What the active connection proved itself to be when it connected: the host and boot its
/// `Hello` named, and the machine switch it was made for (`BCU-09`, `RM-13`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionIdentity {
    host_id: String,
    boot_id: String,
    connection_gen: u64,
}

/// The one active connection and its identity, set and cleared together.
struct ActiveSession {
    session: Arc<HostSession>,
    identity: SessionIdentity,
}

/// Where the host is, and the one active connection to it (local or remote SSH).
struct Shell {
    cf_home: Option<PathBuf>,
    socket: PathBuf,
    /// The local host's program, to start one ONLY when `active_machine_id == "local"` (`RM-13`).
    host_program: Option<PathBuf>,
    /// The window's environment, whose login shell the local host is started with.
    env: Env,
    /// Serializes concurrent `host_connect` / `machine_select` operations (`ARCH-28`, `RM-13`).
    connect_lock: Mutex<()>,
    /// Active target: `"local"` or a saved `MachineProfile::id` in `machines.json`.
    active_machine_id: Mutex<String>,
    /// Monotonically increasing generation bumped on every machine switch (`RM-13`/`RM-14`).
    connection_gen: AtomicU64,
    session: Mutex<Option<ActiveSession>>,
    /// Active event-pump task handle; aborted before spawning a replacement pump (`ARCH-28`).
    pump: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    /// Local authenticated CLI proxy serving `cf4 --machine <name>` over the active SSH session (`RM-05`/`RM-13`).
    proxy_shutdown: Mutex<Option<watch::Sender<bool>>>,
    proxy_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

impl Shell {
    async fn stop_proxy(&self) {
        if let Some(tx) = self.proxy_shutdown.lock().await.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.proxy_task.lock().await.take() {
            handle.abort();
        }
    }

    async fn disconnect_active(&self) {
        if let Some(previous) = self.pump.lock().await.take() {
            previous.abort();
        }
        self.stop_proxy().await;
        if let Some(old) = self.session.lock().await.take() {
            old.session.close();
        }
    }

    /// Closes the window's connection to the local host, when that is the active one, before
    /// the host is stopped on purpose. Its pump is left to tell the pages the host is gone.
    async fn close_local_session(&self) {
        if *self.active_machine_id.lock().await != "local" {
            return;
        }
        if let Some(old) = self.session.lock().await.take() {
            old.session.close();
        }
    }

    async fn active_session(&self) -> Option<Arc<HostSession>> {
        self.session.lock().await.as_ref().map(|active| Arc::clone(&active.session))
    }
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

/// Starts the local host as a program of its own, which goes on when the window is closed, with
/// the environment of the person's login shell over the window's (`cf_host::login`).
#[allow(clippy::disallowed_methods, reason = "the host is started to outlive this program, not run to its end")]
fn start_host(program: &Path, socket: &Path, env: &Env, login: &cf_host::login::Login) -> Result<(), String> {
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
    // The host outlives this window, and an update with a compatible protocol keeps it: it must
    // hold none of this window's descriptors (UPD-21 found it holding one the window inherited).
    cf_process::hold_only_the_streams(&mut command);
    cf_process::while_starting(|| command.spawn())
        .map(|_| ())
        .map_err(|why| format!("the host ({}) could not be started: {why}", program.display()))
}

async fn connect_local_host(shell: &Shell) -> Result<(HostSession, HostHelloInfo), String> {
    let connect = || HostSession::connect_local(&shell.socket, HelloOptions::local("the window").with_events(true));
    match connect().await {
        Ok(pair) => Ok(pair),
        Err(SessionError::Protocol(why)) => Err(format!(
            "the host on {} is of another ConsensFlow 4 ({why}). Stop it with: cf4 host stop; \
             then open this window again",
            shell.socket.display()
        )),
        Err(first) => {
            let Some(program) = &shell.host_program else {
                return Err(format!(
                    "no host answers on {} ({first}), and this window does not know where \
                     the host's program is",
                    shell.socket.display()
                ));
            };
            let launch_bin = {
                let (program, cf_home) = (program.clone(), shell.cf_home.clone());
                // Stage on all Windows installs (including Microsoft Store MSIX) so unpackaged
                // external harness CLIs can run `cf4.exe` from `<cf_home>\runtime\<ver>-<rev>\`
                // without hitting WindowsApps ACL blocks, keeping AppxManifest.xml at 1 Application
                // entry for Store WACK #77 (`REL-18`).
                tokio::task::spawn_blocking(move || local_host_launch_path(&program, cf_home.as_deref()))
                    .await
                    .map_err(|why| format!("staging the host's program stopped: {why}"))?
                    .map_err(|why| format!("the host's program could not be staged to start: {why}"))?
            };
            let env = shell.env.clone();
            let login = tokio::task::spawn_blocking(move || cf_host::login::environment(&env, cf_host::login::LIMIT))
                .await
                .unwrap_or_default();
            let stderr_path = shell.env.cf_home().map(|h| cf_host::log::host_stderr_path(&h));
            let stderr_before =
                stderr_path.as_ref().and_then(|p| std::fs::metadata(p).ok().map(|m| m.len())).unwrap_or(0);
            start_host(&launch_bin, &shell.socket, &shell.env, &login)?;
            let mut tries = 0;
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                match connect().await {
                    Ok(pair) => break Ok(pair),
                    Err(why) if tries >= 50 => {
                        let detail = stderr_path.as_deref().and_then(|p| std::fs::read(p).ok()).and_then(|bytes| {
                            let slice = bytes.get(usize::try_from(stderr_before).unwrap_or(bytes.len())..)?;
                            String::from_utf8_lossy(slice)
                                .lines()
                                .rev()
                                .map(str::trim)
                                .find(|line| !line.is_empty())
                                .map(str::to_owned)
                        });
                        break Err(match detail {
                            Some(line) => format!(
                                "the host was started and does not answer on {} ({line})",
                                shell.socket.display()
                            ),
                            None => {
                                format!("the host was started and does not answer on {}: {why}", shell.socket.display())
                            }
                        });
                    }
                    Err(_) => tries += 1,
                }
            }
        }
    }
}

async fn connect_remote_host(
    shell: &Shell,
    machine_id: &str,
) -> Result<(HostSession, HostHelloInfo, MachineProfile), String> {
    let Some(cf_home) = &shell.cf_home else {
        return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
    };
    let reg = MachineRegistry::load(cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
    let profile = reg.find(machine_id).ok_or_else(|| format!("saved machine '{machine_id}' not found"))?.clone();
    let cfg = SshConfig::for_relay(&profile.ssh_target, profile.relay_command());
    let (session, hello) =
        HostSession::connect_ssh(&cfg, HelloOptions::remote_desktop("the window")).await.map_err(|e| e.to_string())?;
    if let Err(why) = accept_remote_hello(cf_home, &profile, &hello) {
        session.close();
        return Err(why);
    }
    Ok((session, hello, profile))
}

/// Takes a saved machine's `Hello` only when it answers as the host saved for it (or none was
/// saved yet), and only then records what it said.
fn accept_remote_hello(cf_home: &Path, profile: &MachineProfile, hello: &HostHelloInfo) -> Result<(), String> {
    verify_remote_host_identity(profile, &hello.host_id)?;
    record_machine_seen(cf_home, &profile.id, hello);
    Ok(())
}

/// Refuses a saved machine that answers as another host than the one it was saved with: the
/// person reviews a changed identity before the window connects to or controls that machine
/// (`eval-bcu-05.md` §Four targets). A machine not seen before is taken as it answers.
fn verify_remote_host_identity(profile: &MachineProfile, observed_host_id: &str) -> Result<(), String> {
    match profile.last_host_id.as_deref().filter(|pinned| !pinned.is_empty()) {
        Some(pinned) if pinned != observed_host_id => Err(format!(
            "the machine '{}' answered as host '{observed_host_id}', not as host '{pinned}' it was saved \
             with: its identity changed, so the window did not connect to it and kept the saved identity. \
             Review it in Machine Settings; if the change is expected (its host was reinstalled), add the \
             machine again to accept the new identity",
            profile.label
        )),
        _ => Ok(()),
    }
}

fn health_message(health: &ConnectionHealth) -> FromHost {
    match health {
        ConnectionHealth::Connected { last_seen_ms } => {
            FromHost::Health { status: "connected".to_owned(), missed_pongs: 0, last_seen_ms: *last_seen_ms }
        }
        ConnectionHealth::Degraded { missed_pongs, last_seen_ms } => {
            FromHost::Health { status: "degraded".to_owned(), missed_pongs: *missed_pongs, last_seen_ms: *last_seen_ms }
        }
        ConnectionHealth::Unreachable { last_seen_ms } => {
            FromHost::Health { status: "unreachable".to_owned(), missed_pongs: 3, last_seen_ms: *last_seen_ms }
        }
    }
}

/// Connects to the currently selected host (`local` or saved remote SSH machine), starting the
/// local host ONLY when `"local"` is active and starting the local CLI proxy for remote machines.
#[tauri::command]
async fn host_connect(
    app: tauri::AppHandle,
    shell: tauri::State<'_, Shell>,
    updates: tauri::State<'_, UpdatesState>,
    events: Channel<FromHost>,
) -> Result<HostResponse, String> {
    let _connecting = shell.connect_lock.lock().await;
    shell.stop_proxy().await;
    let target = shell.active_machine_id.lock().await.clone();
    if target == "local" && updates.is_handing_off() {
        return Err("the local host is stopped while ConsensFlow 4 installs its update".to_owned());
    }

    let (session, hello, remote_profile) = if target == "local" {
        let (session, hello) = connect_local_host(&shell).await?;
        (session, hello, None)
    } else {
        let (session, hello, profile) = connect_remote_host(&shell, &target).await?;
        (session, hello, Some(profile))
    };

    let session = Arc::new(session);
    let mut said = session.subscribe();
    let mut health_rx = remote_profile.as_ref().map(|_| {
        session.start_heartbeat(DEFAULT_HEARTBEAT_INTERVAL, Duration::from_secs(8), DEFAULT_HEARTBEAT_MAX_MISSES)
    });

    if let (Some(profile), Some(cf_home)) = (remote_profile, &shell.cf_home) {
        let sock = proxy_socket_path(cf_home, &profile.id);
        // A person-only request from inside this machine's own team's terminals is refused.
        let proxy = LocalCliProxy::new(sock, Arc::clone(&session)).with_local_host_socket(&shell.socket);
        let stop = proxy.shutdown_handle();
        let task = tauri::async_runtime::spawn(async move {
            let _ = proxy.run().await;
        });
        *shell.proxy_shutdown.lock().await = Some(stop);
        *shell.proxy_task.lock().await = Some(task);
    }

    let identity = SessionIdentity {
        host_id: hello.host_id.clone(),
        boot_id: hello.boot_id.clone(),
        // Steady while `connect_lock` is held: only machine switches, which hold it too, move it.
        connection_gen: shell.connection_gen.load(Ordering::Relaxed),
    };
    let active = ActiveSession { session: Arc::clone(&session), identity };
    if let Some(old) = shell.session.lock().await.replace(active) {
        old.session.close();
    }

    let handle = tauri::async_runtime::spawn(async move {
        if let Some(rx) = &health_rx {
            let initial = rx.borrow().clone();
            if events.send(health_message(&initial)).is_err() {
                return;
            }
        }
        loop {
            let next = match &mut health_rx {
                Some(rx) => tokio::select! {
                    got = said.recv() => match got {
                        Ok(event) => FromHost::Event { event: Box::new(event) },
                        Err(RecvError::Lagged(_)) => FromHost::Behind,
                        Err(RecvError::Closed) => FromHost::Gone,
                    },
                    changed = rx.changed() => match changed {
                        Ok(()) => health_message(&rx.borrow().clone()),
                        Err(_) => FromHost::Gone,
                    },
                    () = session.closed() => FromHost::Gone,
                },
                None => tokio::select! {
                    got = said.recv() => match got {
                        Ok(event) => FromHost::Event { event: Box::new(event) },
                        Err(RecvError::Lagged(_)) => FromHost::Behind,
                        Err(RecvError::Closed) => FromHost::Gone,
                    },
                    () = session.closed() => FromHost::Gone,
                },
            };
            let gone = matches!(next, FromHost::Gone);
            if events.send(next).is_err() || gone {
                break;
            }
        }
    });
    if let Some(previous) = shell.pump.lock().await.replace(handle) {
        previous.abort();
    }
    if target == "local" {
        if let (Some(cf_home), Some(session)) = (&shell.cf_home, shell.active_session().await) {
            resume_after_update(&app, session, cf_home);
        }
    }
    Ok(hello.to_response())
}

/// What the pages are told of the projects resumed after an update: the notice and its line.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResumeNoticeView {
    #[serde(flatten)]
    notice: ResumeNotice,
    text: String,
}

impl From<ResumeNotice> for ResumeNoticeView {
    fn from(notice: ResumeNotice) -> Self {
        let text = handoff::format_resume_notice(&notice);
        Self { notice, text }
    }
}

/// Resumes, once and in the background, the projects paused for an update, when the local
/// host has just been connected to and some were saved. What it says is kept for
/// `updates_take_resume_notice` (so pages that connect later still see it) and then emitted.
fn resume_after_update(app: &tauri::AppHandle, session: Arc<HostSession>, cf_home: &Path) {
    if !handoff::resume_marker_path(cf_home).exists() {
        return;
    }
    if !app.state::<UpdatesState>().begin_resume() {
        return;
    }
    let (app, cf_home) = (app.clone(), cf_home.to_path_buf());
    tauri::async_runtime::spawn(async move {
        let notice = handoff::consume_and_resume_projects(&session, &cf_home).await;
        let view = notice.clone().map(ResumeNoticeView::from);
        if let Some(view) = &view {
            let _ = writeln!(std::io::stderr(), "consensflow4: updates: {}", view.text);
        }
        app.state::<UpdatesState>().finish_resume(notice);
        if let Some(view) = view {
            if let Err(why) = app.emit(handoff::RESUME_NOTICE_EVENT, &view) {
                let _ = writeln!(std::io::stderr(), "consensflow4: {}: {why}", handoff::RESUME_NOTICE_EVENT);
            }
        }
    });
}

/// One request to the active host, and its answer. A request the pages made for an earlier
/// connection (`expected_connection_gen`), or desktop control not pinned to the active connection,
/// host and boot, is refused here and never sent.
#[tauri::command]
async fn host_request(
    shell: tauri::State<'_, Shell>,
    request: HostRequest,
    expected_connection_gen: Option<u64>,
) -> Result<HostResponse, String> {
    let (session, identity) = match shell.session.lock().await.as_ref() {
        Some(active) => (Arc::clone(&active.session), active.identity.clone()),
        None => return Err("this window is not connected to the host".to_owned()),
    };
    validate_host_request_target(&request, &identity, expected_connection_gen)?;
    session.request(request).await.map_err(|why| why.to_string())
}

/// Checks a request against the active connection before it is routed: the connection the pages
/// made it for, and, for desktop control (Arm, Renew and Stop), the host and boot it names
/// (`BCU-09`, `eval-bcu-05.md` §Four targets). Desktop control must name its connection; other
/// requests may name none. A stale click after a machine switch, a restart of the host or a fall
/// back to Local is refused here, as the host refuses it too.
fn validate_host_request_target(
    request: &HostRequest,
    active: &SessionIdentity,
    expected_connection_gen: Option<u64>,
) -> Result<(), String> {
    let desktop_target = match request {
        HostRequest::DesktopSuperviseArm { expected_host_id, expected_boot_id, .. }
        | HostRequest::DesktopSuperviseRenew { expected_host_id, expected_boot_id, .. }
        | HostRequest::DesktopLeaseForceStop { expected_host_id, expected_boot_id } => {
            Some((expected_host_id.as_deref(), expected_boot_id.as_deref()))
        }
        _ => None,
    };
    match expected_connection_gen {
        Some(wanted) if wanted != active.connection_gen => {
            return Err(format!(
                "this request was made for connection {wanted}, and the window is now on connection {}; \
                 it was not sent",
                active.connection_gen
            ));
        }
        None if desktop_target.is_some() => {
            return Err("desktop control must name the connection it is meant for; it was not sent".to_owned());
        }
        _ => {}
    }
    let Some((expected_host_id, expected_boot_id)) = desktop_target else {
        return Ok(());
    };
    match (expected_host_id.filter(|id| !id.is_empty()), expected_boot_id.filter(|id| !id.is_empty())) {
        (Some(host_id), Some(boot_id)) if host_id == active.host_id && boot_id == active.boot_id => Ok(()),
        (Some(host_id), Some(boot_id)) => Err(format!(
            "desktop control was meant for host '{host_id}' (boot '{boot_id}'), and the window is connected \
             to host '{}' (boot '{}'); it was not sent",
            active.host_id, active.boot_id
        )),
        _ => Err("desktop control must name the host and boot it is meant for; it was not sent".to_owned()),
    }
}

/// Lists saved machines plus active target & connection generation (`RM-13`).
#[tauri::command]
async fn machines_list(shell: tauri::State<'_, Shell>) -> Result<MachinesState, String> {
    let active = shell.active_machine_id.lock().await.clone();
    let gen = shell.connection_gen.load(Ordering::Relaxed);
    Ok(snapshot_machines(shell.cf_home.as_deref(), &active, gen))
}

/// Switches the active machine (`"local"` or a saved remote ID), cleanly closing the previous
/// session & local CLI proxy and incrementing `connection_gen` (`RM-13`).
#[tauri::command]
async fn machine_select(shell: tauri::State<'_, Shell>, machine_id: String) -> Result<MachinesState, String> {
    let _connecting = shell.connect_lock.lock().await;
    let target = machine_id.trim();
    if target != "local" {
        let Some(cf_home) = &shell.cf_home else {
            return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
        };
        let reg = MachineRegistry::load(cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
        if reg.find(target).is_none() {
            return Err(format!("unknown machine '{target}'"));
        }
    }
    shell.disconnect_active().await;
    let resolved_id = if target == "local" {
        "local".to_owned()
    } else {
        shell
            .cf_home
            .as_deref()
            .and_then(|home| MachineRegistry::load(home).ok())
            .and_then(|reg| reg.find(target).map(|m| m.id.clone()))
            .unwrap_or_else(|| target.to_owned())
    };
    *shell.active_machine_id.lock().await = resolved_id.clone();
    let gen = shell.connection_gen.fetch_add(1, Ordering::Relaxed) + 1;
    Ok(snapshot_machines(shell.cf_home.as_deref(), &resolved_id, gen))
}

/// Probes a remote SSH machine before installation (`RM-11`, `RM-13`).
#[tauri::command]
async fn machine_add_probe(ssh_target: String, askpass_reply: Option<String>) -> Result<RemoteProbe, String> {
    probe_remote_target(ssh_target, askpass_reply).await
}

/// Installs ConsensFlow Host over SSH (Install A, 4-stage progress) and saves the machine (`RM-11`, `RM-13`).
#[tauri::command]
#[allow(clippy::too_many_arguments, reason = "Tauri IPC command parameters are deserialized by name from JS")]
async fn machine_add_install(
    shell: tauri::State<'_, Shell>,
    label: String,
    ssh_target: String,
    run_mode: MachineRunMode,
    askpass_reply: Option<String>,
    remote_home: Option<String>,
    register_service: Option<bool>,
    progress: Channel<BootstrapProgress>,
) -> Result<InstallMachineOutcome, String> {
    let Some(cf_home) = shell.cf_home.clone() else {
        return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
    };
    let env_remote_home = shell.env.text("CF4_REMOTE_HOME_OVERRIDE").map(str::to_owned);
    let env_register = shell.env.text("CF4_REMOTE_NO_REGISTER").is_none();
    let args = InstallMachineArgs {
        label,
        ssh_target,
        run_mode,
        askpass_reply,
        remote_home: remote_home.or(env_remote_home),
        register_service: register_service.unwrap_or(env_register),
    };
    install_and_save_machine(cf_home, shell.env.clone(), args, |step| {
        let _ = progress.send(step);
    })
    .await
}

/// Registers an already-installed remote SSH machine without re-downloading an archive (`RM-13`).
#[tauri::command]
async fn machine_register_existing(
    shell: tauri::State<'_, Shell>,
    label: String,
    ssh_target: String,
    run_mode: MachineRunMode,
    remote_cf4: Option<String>,
    probe: Option<RemoteProbe>,
) -> Result<MachineProfile, String> {
    let Some(cf_home) = &shell.cf_home else {
        return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
    };
    register_existing_machine(cf_home, &label, &ssh_target, run_mode, remote_cf4, probe)
}

/// Removes a saved remote machine profile (never deleting remote project files) (`RM-13`, `RM-14`).
#[tauri::command]
async fn machine_remove(shell: tauri::State<'_, Shell>, machine_id: String) -> Result<MachinesState, String> {
    let _connecting = shell.connect_lock.lock().await;
    if machine_id == "local" {
        return Err("the local machine cannot be removed".to_owned());
    }
    let Some(cf_home) = &shell.cf_home else {
        return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
    };
    let mut reg = MachineRegistry::load(cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
    let removed = reg.remove(&machine_id);
    if removed {
        reg.save(cf_home).map_err(|e| format!("could not save machines.json: {e}"))?;
    }
    let active = shell.active_machine_id.lock().await;
    let gen = if *active == machine_id {
        drop(active);
        shell.disconnect_active().await;
        let mut active = shell.active_machine_id.lock().await;
        *active = "local".to_owned();
        shell.connection_gen.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        drop(active);
        shell.connection_gen.load(Ordering::Relaxed)
    };
    let now_active = shell.active_machine_id.lock().await.clone();
    Ok(snapshot_machines(Some(cf_home), &now_active, gen))
}

/// Stages (or stages + activates) a signed host release on a remote machine (`RM-12`, `RM-13`).
#[tauri::command]
async fn machine_update_host(
    shell: tauri::State<'_, Shell>,
    machine_id: String,
    activate_now: bool,
    askpass_reply: Option<String>,
) -> Result<UpdateHostOutcome, String> {
    let Some(cf_home) = shell.cf_home.clone() else {
        return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
    };
    let previous_boot_id = {
        let active = shell.active_machine_id.lock().await.clone();
        if active == machine_id {
            shell.session.lock().await.as_ref().map(|current| current.identity.boot_id.clone())
        } else {
            None
        }
    };
    update_saved_machine(&cf_home, &shell.env, &machine_id, activate_now, previous_boot_id, askpass_reply).await
}

/// Changes the remote host background service mode (`user` default vs `boot` opt-in, `RM-10`/`RM-14`).
#[tauri::command]
async fn machine_change_run_mode(
    shell: tauri::State<'_, Shell>,
    machine_id: String,
    run_mode: MachineRunMode,
    askpass_reply: Option<String>,
) -> Result<MachineProfile, String> {
    let Some(cf_home) = shell.cf_home.clone() else {
        return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
    };
    change_machine_run_mode(&cf_home, &machine_id, run_mode, askpass_reply).await
}

/// Checks whether the local `cf-host` is running without auto-starting it (`RM-13`).
#[tauri::command]
async fn local_host_status(shell: tauri::State<'_, Shell>) -> Result<LocalHostStatus, String> {
    Ok(check_local_host_status(&shell.socket).await)
}

/// Cleanly stops the local `cf-host` (`RM-13`).
#[tauri::command]
async fn local_host_stop(shell: tauri::State<'_, Shell>) -> Result<bool, String> {
    stop_local_host(&shell.socket).await
}

/// Stops the local `cf-host` so the next connection starts the one this window ships
/// (`UPD-18`). With `resume_projects` (the default) its open projects are paused first and
/// resumed, in their saved conversations, by the next host this window connects to. The pages
/// pause their reconnecting while this runs and reconnect when it answers.
#[tauri::command]
async fn local_host_restart(
    shell: tauri::State<'_, Shell>,
    updates: tauri::State<'_, UpdatesState>,
    resume_projects: Option<bool>,
) -> Result<LocalHostStopped, String> {
    if updates.is_handing_off() {
        return Err("ConsensFlow 4 is installing its update; the local host restarts with it.".to_owned());
    }
    let _connecting = shell.connect_lock.lock().await;
    shell.close_local_session().await;
    if resume_projects.unwrap_or(true) {
        let Some(cf_home) = &shell.cf_home else {
            return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
        };
        handoff::pause_and_stop_local_host(&shell.socket, cf_home, handoff::HOST_DOWN_TIMEOUT).await
    } else {
        let stopped = stop_local_host(&shell.socket).await?;
        if stopped {
            handoff::wait_until_local_host_down(&shell.socket, handoff::HOST_DOWN_TIMEOUT).await?;
        }
        Ok(LocalHostStopped { stopped, ..LocalHostStopped::default() })
    }
}

/// Asks the person for a folder with the system's own dialog, for a local project.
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

const MAX_CLIPBOARD_BYTES: usize = 25 * 1024 * 1024;

#[tauri::command]
async fn save_clipboard_image(bytes_base64: String, ext: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        save_clipboard_image_in(&std::env::temp_dir().join("consensflow4-paste"), &bytes_base64, &ext)
    })
    .await
    .map_err(|_| "Could not save the clipboard image.")?
}

fn save_clipboard_image_in(dir: &Path, encoded: &str, ext: &str) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    if !matches!(ext, "png" | "jpg" | "webp" | "gif") {
        return Err("Unsupported clipboard image format.".into());
    }
    const TOO_LARGE: &str = "The clipboard image exceeds 25 MiB.";
    // Bound the allocation first. The last quartet can still yield one or two extra bytes.
    if encoded.len() > MAX_CLIPBOARD_BYTES.div_ceil(3) * 4 {
        return Err(TOO_LARGE.into());
    }
    let bytes = STANDARD.decode(encoded).map_err(|_| "Invalid clipboard image data.")?;
    if bytes.len() > MAX_CLIPBOARD_BYTES {
        return Err(TOO_LARGE.into());
    }
    write_clipboard_image(dir, &bytes, ext)
        .map_err(|why| format!("Could not save the clipboard image: {why}"))?
        .into_os_string()
        .into_string()
        .map_err(|_| "Could not represent the clipboard image path as text.".into())
}

fn write_clipboard_image(dir: &Path, bytes: &[u8], ext: &str) -> std::io::Result<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::{fs, io};

    #[cfg(unix)]
    let created = fs::DirBuilder::new().mode(0o700).create(dir);
    #[cfg(not(unix))]
    let created = fs::create_dir(dir);
    if let Err(why) = created {
        if why.kind() != io::ErrorKind::AlreadyExists {
            return Err(why);
        }
    }
    // Never follow a pre-existing link or prune a directory belonging to someone else.
    let metadata = dir.symlink_metadata()?;
    if !metadata.is_dir() {
        return Err(io::Error::other("invalid paste directory"));
    }
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no arguments or preconditions.
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o777 != 0o700 {
            return Err(io::Error::other("paste directory is not private"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("invalid paste directory"));
        }
    }
    prune_clipboard_images(dir);
    let path = dir.join(format!("paste-{}.{ext}", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.write(true).create_new(true).open(&path)?;
    if let Err(why) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(why);
    }
    Ok(path)
}

fn prune_clipboard_images(dir: &Path) {
    use cf_base::time::{Clock, SystemClock};
    let now = std::time::UNIX_EPOCH + Duration::from_millis(SystemClock.now_ms());
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("paste-") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else { continue };
        let Ok(modified) = metadata.modified() else { continue };
        if metadata.is_file() && now.duration_since(modified).is_ok_and(|age| age > Duration::from_secs(24 * 3600)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Updates (UPD-12): the window's own updater, as the pages ask for it. Every changed snapshot is
// also emitted as `updates://changed`.
// ---------------------------------------------------------------------------------------------

/// The protocol range of the local host: from this window's connection to it when the local
/// machine is active, otherwise asked of whatever host answers on the local socket, without
/// starting one. `None` when no local host answers.
async fn local_host_protocol(shell: &Shell) -> Option<ProtocolRange> {
    if *shell.active_machine_id.lock().await == "local" {
        let session = shell.active_session().await;
        if let Some(hello) = session.as_deref().filter(|s| !s.is_closed()).and_then(HostSession::hello_info) {
            return Some(ProtocolRange { min: hello.min_protocol, max: hello.max_protocol });
        }
    }
    handoff::probe_local_protocol(&shell.socket).await
}

/// Where the window's updates stand.
#[tauri::command]
async fn updates_snapshot(updates: tauri::State<'_, UpdatesState>) -> Result<UpdateSnapshot, String> {
    Ok(updates.manager()?.snapshot())
}

/// Looks at the chosen channel's feed; `force` when the person asked.
#[tauri::command]
async fn updates_check(
    updates: tauri::State<'_, UpdatesState>,
    shell: tauri::State<'_, Shell>,
    force: Option<bool>,
) -> Result<UpdateSnapshot, String> {
    let manager = updates.manager()?.clone();
    let running = local_host_protocol(&shell).await;
    Ok(manager.check(force.unwrap_or(false), running).await)
}

/// Chooses the channel: `alpha` or `stable`.
#[tauri::command]
async fn updates_set_channel(
    updates: tauri::State<'_, UpdatesState>,
    channel: String,
) -> Result<UpdateSnapshot, String> {
    let channel = updates::parse_selectable_channel(&channel)?;
    updates.manager()?.set_channel(channel)
}

/// Keeps the channel in an `updates.json` that could not be read, writing a good one.
#[tauri::command]
async fn updates_keep_channel(updates: tauri::State<'_, UpdatesState>) -> Result<UpdateSnapshot, String> {
    updates.manager()?.keep_channel()
}

/// Downloads and verifies the offered file.
#[tauri::command]
async fn updates_download(updates: tauri::State<'_, UpdatesState>) -> Result<UpdateSnapshot, String> {
    let manager = updates.manager()?.clone();
    manager.download().await
}

/// Installs the `Ready` file. On a Mac the new app is swapped in (`UPD-13`) and, once this
/// answer has had time to reach the pages, the window quits and is opened again (`UPD-14`).
/// On Windows the verified NSIS setup is started detached (`UPD-16b`), keeping a
/// protocol-compatible host unless `restart_host` (default `false`) asks otherwise; once this
/// answer has had time to reach the pages the window quits, and the setup replaces it and
/// starts it again (`/RELAUNCH`). Elsewhere this fails before anything is replaced, and the
/// verified file stays `Ready`.
#[tauri::command]
async fn updates_install(
    app: tauri::AppHandle,
    updates: tauri::State<'_, UpdatesState>,
    shell: tauri::State<'_, Shell>,
    restart_host: Option<bool>,
) -> Result<UpdateSnapshot, String> {
    let manager = updates.manager()?.clone();
    #[cfg(target_os = "macos")]
    {
        // The Mac app holds no host of its own to keep or restart here.
        let _ = restart_host;
        let env = shell.env.clone();
        let snapshot = tauri::async_runtime::spawn_blocking(move || updates::install_mac_update(&manager, &env))
            .await
            .map_err(|why| format!("the install stopped unexpectedly: {why}"))??;
        quit_for_installed_update(&app, &snapshot);
        Ok(snapshot)
    }
    #[cfg(windows)]
    {
        let _ = &shell;
        let restart_host = restart_host.unwrap_or(false);
        let snapshot =
            tauri::async_runtime::spawn_blocking(move || updates::install_windows_update(&manager, restart_host))
                .await
                .map_err(|why| format!("the install stopped unexpectedly: {why}"))??;
        quit_for_installed_update(&app, &snapshot);
        Ok(snapshot)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (&app, &shell, restart_host);
        tauri::async_runtime::spawn_blocking(move || manager.install_with(true, updates::platform_install_stub))
            .await
            .map_err(|why| format!("the install stopped unexpectedly: {why}"))?
    }
}

/// Once the install's answer has had time to reach the pages, quits for the installed update:
/// on a Mac the armed relaunch opens the new app (`UPD-14`); on Windows the setup waits for
/// this window to close before replacing `cf-desktop.exe` and starting it again (`UPD-16b`).
/// Returns whether the window is quitting.
#[cfg(any(target_os = "macos", windows))]
fn quit_for_installed_update(app: &tauri::AppHandle, snapshot: &UpdateSnapshot) -> bool {
    #[cfg(target_os = "macos")]
    let quitting = snapshot.swapped && updates::macos_relaunch::is_armed();
    #[cfg(windows)]
    let quitting = snapshot.swapped;
    if !quitting {
        return false;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Long enough for the command's answer to reach the pages before the exit.
        tokio::time::sleep(Duration::from_millis(150)).await;
        let on_main = app.clone();
        #[cfg(target_os = "macos")]
        {
            let ran = app.run_on_main_thread(move || {
                updates::macos_relaunch::relaunch_once(|| close_before_exit(&on_main));
            });
            if ran.is_err() {
                updates::macos_relaunch::relaunch_once(|| close_before_exit(&app));
            }
        }
        #[cfg(windows)]
        {
            let ran = app.run_on_main_thread(move || {
                close_before_exit(&on_main);
                std::process::exit(0);
            });
            if ran.is_err() {
                close_before_exit(&app);
                std::process::exit(0);
            }
        }
    });
    true
}

/// What a restart of the local host would cut now, weighed against the update on offer (or
/// this window's own version): asked through the window's connection when the local machine
/// is active, otherwise of the host on the local socket, never starting one (`UPD-18`).
#[tauri::command]
async fn updates_readiness(
    updates: tauri::State<'_, UpdatesState>,
    shell: tauri::State<'_, Shell>,
) -> Result<LocalHostReadinessView, String> {
    let own_version = env!("CARGO_PKG_VERSION");
    let own_range = cf_host::updater::CLIENT_PROTOCOL_RANGE;
    let wanted = match updates.manager() {
        Ok(manager) => WantedRelease::from_phase(&manager.snapshot().phase, own_version, own_range),
        Err(_) => {
            WantedRelease { version: own_version.to_owned(), min_protocol: own_range.0, max_protocol: own_range.1 }
        }
    };
    let active = if *shell.active_machine_id.lock().await == "local" { shell.active_session().await } else { None };
    Ok(handoff::local_host_readiness(active.as_deref(), &shell.socket, &wanted).await)
}

/// "Pause projects, update & restart" (`UPD-18`): with a `Ready` update this window can
/// install, pauses the local host's open projects (saving them to be resumed), stops it and
/// waits until it is gone, then installs the update and quits for it as `updates_install`
/// does. The relaunched window starts the new host and resumes the projects once. Nothing is
/// stopped when the update cannot be installed; when the host cannot be stopped the update
/// stays `Ready`; when the install fails after the stop, the window starts the host again on
/// its next connection and resumes the projects then.
#[tauri::command]
async fn updates_pause_and_install(
    app: tauri::AppHandle,
    updates: tauri::State<'_, UpdatesState>,
    shell: tauri::State<'_, Shell>,
) -> Result<UpdateSnapshot, String> {
    let manager = updates.manager()?.clone();
    updates::check_installable(&manager)?;
    let Some(cf_home) = shell.cf_home.clone() else {
        return Err("no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned());
    };
    if !updates.begin_handoff() {
        return Err("The update is already being installed.".to_owned());
    }
    let outcome = pause_and_install(&app, &manager, &shell, &cf_home).await;
    if !matches!(outcome, Ok((_, true))) {
        updates.end_handoff();
    }
    outcome.map(|(snapshot, _)| snapshot)
}

/// [`updates_pause_and_install`] once claimed: the snapshot, and whether the window quits.
async fn pause_and_install(
    app: &tauri::AppHandle,
    manager: &updates::manager::UpdateManager,
    shell: &Shell,
    cf_home: &Path,
) -> Result<(UpdateSnapshot, bool), String> {
    // No connection of this window starts a host while this one is stopped for the install.
    let _connecting = shell.connect_lock.lock().await;
    shell.close_local_session().await;
    let stopped = handoff::pause_and_stop_local_host(&shell.socket, cf_home, handoff::HOST_DOWN_TIMEOUT).await?;
    let _ = writeln!(
        std::io::stderr(),
        "consensflow4: updates: local host stopped for the update ({}); projects paused: [{}]{}",
        if stopped.stopped { "it was running" } else { "none was running" },
        stopped.paused_projects.join(", "),
        stopped.note.as_deref().map(|note| format!("; {note}")).unwrap_or_default()
    );
    #[cfg(target_os = "macos")]
    {
        let (manager, env) = (manager.clone(), shell.env.clone());
        let snapshot = tauri::async_runtime::spawn_blocking(move || updates::install_mac_update(&manager, &env))
            .await
            .map_err(|why| format!("the install stopped unexpectedly: {why}"))??;
        let quitting = quit_for_installed_update(app, &snapshot);
        Ok((snapshot, quitting))
    }
    #[cfg(windows)]
    {
        // The host was just stopped: the setup starts the new one, never keeps the old.
        let manager = manager.clone();
        let snapshot = tauri::async_runtime::spawn_blocking(move || updates::install_windows_update(&manager, true))
            .await
            .map_err(|why| format!("the install stopped unexpectedly: {why}"))??;
        let quitting = quit_for_installed_update(app, &snapshot);
        Ok((snapshot, quitting))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = app;
        let manager = manager.clone();
        let snapshot =
            tauri::async_runtime::spawn_blocking(move || manager.install_with(true, updates::platform_install_stub))
                .await
                .map_err(|why| format!("the install stopped unexpectedly: {why}"))??;
        Ok((snapshot, false))
    }
}

/// What resuming the projects paused for an update said, once: the pages ask for it when they
/// start (they may have missed `updates://resume-notice`); taking it leaves nothing.
#[tauri::command]
async fn updates_take_resume_notice(
    updates: tauri::State<'_, UpdatesState>,
) -> Result<Option<ResumeNoticeView>, String> {
    Ok(updates.take_resume_notice().map(ResumeNoticeView::from))
}

/// Opens the release page of `version`, or of the version on offer. The address is built here
/// from a canonical version; no address from the pages or the feed is opened.
#[tauri::command]
async fn updates_open_page(updates: tauri::State<'_, UpdatesState>, version: Option<String>) -> Result<(), String> {
    let snapshot = updates.manager()?.snapshot();
    let url = updates::release_page_url(version.as_deref(), &snapshot)?;
    link::open_link(url).await
}

/// Opens the macOS settings pane where Local Network access is granted. Once it has opened,
/// the Local Network notice is taken as seen for this version.
#[tauri::command]
async fn updates_open_local_network_settings(updates: tauri::State<'_, UpdatesState>) -> Result<(), String> {
    let manager = updates.manager()?.clone();
    tauri::async_runtime::spawn_blocking(move || {
        updates::local_network::open_local_network_settings(updates::floor::current_macos_major())?;
        manager.dismiss_local_network_notice().map(drop)
    })
    .await
    .map_err(|why| format!("could not open System Settings: {why}"))?
}

/// Triggers macOS desktop-control permission registration and opens the matching Privacy &
/// Security settings pane on this Mac. Only called on explicit user click for the local host.
#[tauri::command]
async fn desktop_open_control_permission_settings() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(updates::local_network::open_desktop_control_settings)
        .await
        .map_err(|why| format!("could not open System Settings: {why}"))?
}

/// Triggers macOS Screen Recording registration and opens Screen & System Audio Recording in
/// System Settings on this Mac. Only called on explicit user click for the local host.
#[tauri::command]
async fn desktop_open_screen_recording_settings() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(updates::local_network::open_screen_recording_settings)
        .await
        .map_err(|why| format!("could not open System Settings: {why}"))?
}

/// The person has read the Local Network notice: it is not shown again for this version.
#[tauri::command]
async fn updates_dismiss_local_network_notice(
    updates: tauri::State<'_, UpdatesState>,
) -> Result<UpdateSnapshot, String> {
    let manager = updates.manager()?.clone();
    tauri::async_runtime::spawn_blocking(move || manager.dismiss_local_network_notice())
        .await
        .map_err(|why| format!("the notice could not be dismissed: {why}"))?
}

/// Emits every changed update snapshot to the pages. A closed window is not an error worth more
/// than a line.
fn attach_updates_listener(app: &tauri::App) {
    let handle = app.handle().clone();
    let state = app.state::<UpdatesState>();
    let Ok(manager) = state.manager() else {
        return;
    };
    manager.set_listener(Arc::new(move |snapshot: UpdateSnapshot| {
        if let Err(why) = handle.emit(updates::CHANGED_EVENT, &snapshot) {
            let _ = writeln!(std::io::stderr(), "consensflow4: {}: {why}", updates::CHANGED_EVENT);
        }
    }));
}

/// The pages open their Updates dialog.
fn open_updates_dialog(app: &tauri::AppHandle) {
    if let Err(why) = app.emit(updates::OPEN_DIALOG_EVENT, ()) {
        let _ = writeln!(std::io::stderr(), "consensflow4: {}: {why}", updates::OPEN_DIALOG_EVENT);
    }
}

fn attach_host_menu(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::menu::{Menu, MenuItemBuilder, SubmenuBuilder};
    let menu = Menu::default(app.handle())?;
    let check_item = MenuItemBuilder::with_id(updates::CHECK_MENU_ID, "Check for Updates…").build(app)?;
    // On a Mac it follows "About" in the app's menu; elsewhere it ends the Help menu.
    #[cfg(target_os = "macos")]
    let placed = match menu.items()?.first().and_then(|item| item.as_submenu().cloned()) {
        Some(app_menu) => app_menu.insert(&check_item, 1).is_ok(),
        None => false,
    };
    #[cfg(not(target_os = "macos"))]
    let placed = match menu.get(tauri::menu::HELP_SUBMENU_ID).and_then(|item| item.as_submenu().cloned()) {
        Some(help) => help.append(&check_item).is_ok(),
        None => false,
    };
    if !placed {
        menu.append(&SubmenuBuilder::new(app, "Updates").item(&check_item).build()?)?;
    }
    let stop_item = MenuItemBuilder::with_id("stop_local_host", "Stop Local Host").build(app)?;
    let host_submenu = SubmenuBuilder::new(app, "Host").item(&stop_item).build()?;
    menu.append(&host_submenu)?;
    app.set_menu(menu)?;
    Ok(())
}

/// Closes the local SSH process and CLI proxy; the remote host and its agents keep running.
fn close_connections(handle: &tauri::AppHandle) {
    let shell_state = handle.state::<Shell>();
    if let Ok(mut guard) = shell_state.proxy_shutdown.try_lock() {
        if let Some(tx) = guard.take() {
            let _ = tx.send(true);
        }
    }
    if let Ok(mut guard) = shell_state.session.try_lock() {
        if let Some(active) = guard.take() {
            active.session.close();
        }
    };
}

/// Windows' end of a Store install of the window (`UPD-25`, `updates/win_lifecycle.rs`): it is
/// restarted after a Store update or a restart of Windows, and the local host's open projects
/// are saved to be resumed by the next window. Nothing of it is fatal: what fails is logged.
#[cfg(windows)]
fn attach_windows_session_end(app: &tauri::App) {
    use updates::install_kind::{classify_install, probe_install};
    use updates::win_lifecycle;

    let shell = app.state::<Shell>();
    let probe = probe_install(&shell.env);
    if !win_lifecycle::wanted(&classify_install(&probe), &probe.windows.package) {
        return;
    }
    let Some(cf_home) = shell.cf_home.clone() else {
        return;
    };
    let hwnd = match app.get_webview_window("main").map(|window| window.hwnd()) {
        Some(Ok(hwnd)) => Some(hwnd.0),
        Some(Err(why)) => {
            let _ = writeln!(std::io::stderr(), "consensflow4: updates: the main window has no handle: {why}");
            None
        }
        None => None,
    };
    let handle = app.handle().clone();
    let open_projects: win_lifecycle::OpenProjects = Box::new(move || open_projects_at_session_end(&handle));
    for why in win_lifecycle::activate(hwnd, cf_home, open_projects) {
        let _ = writeln!(std::io::stderr(), "consensflow4: updates: {why}");
    }
}

/// The local host's open projects, asked from the window's own thread while Windows ends it: the
/// thread waits at most [`updates::win_lifecycle::SAVE_BUDGET`], whatever the host does.
#[cfg(windows)]
fn open_projects_at_session_end(handle: &tauri::AppHandle) -> Result<Vec<String>, String> {
    use updates::win_lifecycle::SAVE_BUDGET;

    let (tx, rx) = std::sync::mpsc::channel();
    let app = handle.clone();
    tauri::async_runtime::spawn(async move {
        let shell = app.state::<Shell>();
        let asked = async {
            let active =
                if *shell.active_machine_id.lock().await == "local" { shell.active_session().await } else { None };
            handoff::open_local_projects(active.as_deref(), &shell.socket).await
        };
        let listed = tokio::time::timeout(SAVE_BUDGET, asked)
            .await
            .unwrap_or_else(|_| Err(format!("no answer within {SAVE_BUDGET:?}")));
        let _ = tx.send(listed);
    });
    rx.recv_timeout(SAVE_BUDGET).unwrap_or_else(|_| Err(format!("no answer within {SAVE_BUDGET:?}")))
}

/// What the window does before it quits for a relaunch after an update: what its own exit
/// does, then Tauri's cleanup before a process exit.
#[cfg(any(target_os = "macos", windows))]
fn close_before_exit(handle: &tauri::AppHandle) {
    close_connections(handle);
    handle.cleanup_before_exit();
}

fn main() -> ExitCode {
    // The one read of the environment.
    let env = Env::from_process();
    let cf_home = env.cf_home();
    // Read before anything here (the local host above all) can create the board: whether this
    // home folder was used before decides the Local Network notice after an update.
    let earlier_run = cf_home.as_deref().is_some_and(updates::local_network::detect_earlier_run);
    let Some(socket) = env.path("CF4_SOCKET").or_else(|| cf_home.as_ref().map(|home| home.join("host.sock"))) else {
        let _ = writeln!(std::io::stderr(), "consensflow4: no home folder is known (HOME or CONSENSFLOW4_HOME)");
        return ExitCode::FAILURE;
    };
    // The local host's program: named, or the one beside this program.
    let host_program = env
        .path("CF4_HOST_BIN")
        .or_else(|| host_beside(std::env::current_exe().ok()?.parent()?, std::env::consts::EXE_SUFFIX));
    let updates_state = UpdatesState::start(&env, cf_home.clone(), earlier_run);
    if let Err(why) = updates_state.manager() {
        let _ = writeln!(std::io::stderr(), "consensflow4: {why}");
    }
    let shell = Shell {
        cf_home,
        socket: socket.clone(),
        host_program,
        env: env.clone(),
        connect_lock: Mutex::new(()),
        active_machine_id: Mutex::new("local".to_owned()),
        connection_gen: AtomicU64::new(1),
        session: Mutex::new(None),
        pump: Mutex::new(None),
        proxy_shutdown: Mutex::new(None),
        proxy_task: Mutex::new(None),
    };
    let menu_socket = socket;
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(shell)
        .manage(updates_state)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "stop_local_host" => {
                let sock = menu_socket.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = stop_local_host(&sock).await;
                });
            }
            updates::CHECK_MENU_ID => open_updates_dialog(app),
            _ => {}
        });

    #[cfg(feature = "test-door")]
    let builder = {
        let door = std::sync::Arc::new(test_door::Door::default());
        let at = env.path("CF4_TEST_DOOR");
        builder
            .manage(std::sync::Arc::clone(&door))
            .invoke_handler(tauri::generate_handler![
                host_connect,
                host_request,
                choose_folder,
                save_clipboard_image,
                link::open_link,
                machines_list,
                machine_select,
                machine_add_probe,
                machine_add_install,
                machine_register_existing,
                machine_remove,
                machine_update_host,
                machine_change_run_mode,
                local_host_status,
                local_host_stop,
                updates_snapshot,
                updates_check,
                updates_set_channel,
                updates_keep_channel,
                updates_download,
                updates_install,
                updates_open_page,
                updates_open_local_network_settings,
                desktop_open_control_permission_settings,
                desktop_open_screen_recording_settings,
                updates_dismiss_local_network_notice,
                updates_readiness,
                updates_pause_and_install,
                updates_take_resume_notice,
                local_host_restart,
                test_door::test_door_said
            ])
            .setup(move |app| {
                let _ = attach_host_menu(app);
                attach_updates_listener(app);
                #[cfg(windows)]
                attach_windows_session_end(app);
                if let Some(at) = at {
                    test_door::open(app.handle().clone(), door, at);
                }
                Ok(())
            })
    };
    #[cfg(not(feature = "test-door"))]
    let builder = builder
        .invoke_handler(tauri::generate_handler![
            host_connect,
            host_request,
            choose_folder,
            save_clipboard_image,
            link::open_link,
            machines_list,
            machine_select,
            machine_add_probe,
            machine_add_install,
            machine_register_existing,
            machine_remove,
            machine_update_host,
            machine_change_run_mode,
            local_host_status,
            local_host_stop,
            updates_snapshot,
            updates_check,
            updates_set_channel,
            updates_keep_channel,
            updates_download,
            updates_install,
            updates_open_page,
            updates_open_local_network_settings,
            desktop_open_control_permission_settings,
            desktop_open_screen_recording_settings,
            updates_dismiss_local_network_notice,
            updates_readiness,
            updates_pause_and_install,
            updates_take_resume_notice,
            local_host_restart,
        ])
        .setup(|app| {
            let _ = attach_host_menu(app);
            attach_updates_listener(app);
            #[cfg(windows)]
            attach_windows_session_end(app);
            Ok(())
        });

    match builder.build(tauri::generate_context!()) {
        Ok(app) => {
            app.run(|handle, event| {
                if let tauri::RunEvent::Exit = event {
                    close_connections(handle);
                    // The last thing done here: every descriptor this process holds becomes
                    // close-on-exec, so a program started after the loop ends (Tauri's restart
                    // into an updated app) is left none of its sockets, pipes or terminals.
                    match std::panic::catch_unwind(cf_process::close_all_on_exec) {
                        Ok(Ok(())) => {}
                        Ok(Err(why)) => {
                            let _ = writeln!(std::io::stderr(), "consensflow4: at exit: {why}");
                        }
                        Err(_) => {
                            let _ = writeln!(std::io::stderr(), "consensflow4: at exit: the descriptor sweep panicked");
                        }
                    }
                }
            });
            ExitCode::SUCCESS
        }
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "consensflow4: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn paste_dir() -> PathBuf {
        std::env::temp_dir().join(format!("cf4-paste-test-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn save_clipboard_image_creates_private_unique_files() {
        let dir = paste_dir();
        for ext in ["png", "jpg", "webp", "gif"] {
            let path = PathBuf::from(save_clipboard_image_in(&dir, "iVBORw==", ext).unwrap());
            assert_eq!(path.parent(), Some(dir.as_path()));
            assert_eq!(path.extension().unwrap(), ext);
            let name = path.file_stem().unwrap().to_str().unwrap();
            assert!(uuid::Uuid::parse_str(name.strip_prefix("paste-").unwrap()).is_ok());
            assert_eq!(std::fs::read(&path).unwrap(), [0x89, b'P', b'N', b'G']);
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
                assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_clipboard_image_rejects_bad_extension_and_encoding() {
        let dir = paste_dir();
        for ext in ["PNG", "jpeg", "svg", "../png", "png/other", ""] {
            assert!(save_clipboard_image_in(&dir, "YQ==", ext).is_err());
        }
        assert!(save_clipboard_image_in(&dir, "???", "png").is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn save_clipboard_image_enforces_decoded_size() {
        let dir = paste_dir();
        // 25 MiB plus one byte encodes to the same length as exactly 25 MiB.
        let mut encoded = "A".repeat(MAX_CLIPBOARD_BYTES.div_ceil(3) * 4 - 1);
        encoded.push('=');
        assert!(save_clipboard_image_in(&dir, &encoded, "png").unwrap_err().contains("25 MiB"));
        assert!(!dir.exists());
    }

    #[test]
    fn save_clipboard_image_prunes_only_old_pastes() {
        let dir = paste_dir();
        let save = || PathBuf::from(save_clipboard_image_in(&dir, "YQ==", "png").unwrap());
        let old = save();
        let recent = save();
        let unrelated = dir.join("other");
        std::fs::write(&unrelated, b"keep").unwrap();
        for path in [&old, &unrelated] {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        }
        assert!(save().exists());
        assert!(!old.exists());
        assert!(recent.exists() && unrelated.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn save_clipboard_image_refuses_a_link_to_another_directory() {
        let dir = paste_dir();
        let link = paste_dir();
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(save_clipboard_image_in(&link, "YQ==", "png").is_err());
        assert_eq!(dir.read_dir().unwrap().count(), 0);
        std::fs::remove_file(link).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    fn hello_from(host_id: &str) -> HostHelloInfo {
        HostHelloInfo {
            protocol_version: cf_proto::PROTOCOL_VERSION,
            min_protocol: cf_proto::MIN_PROTOCOL_VERSION,
            max_protocol: cf_proto::PROTOCOL_VERSION,
            host_id: host_id.to_owned(),
            boot_id: "boot-1".to_owned(),
            host_version: "4.0.0".to_owned(),
            host_pid: 1,
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            hostname: "box".to_owned(),
            home_dir: "/home/me".to_owned(),
            path_sep: "/".to_owned(),
            capabilities: Vec::new(),
            max_frame_bytes: 1024,
        }
    }

    /// A home folder whose `machines.json` saves one machine, pinned to `pinned` when given.
    fn home_with_machine(pinned: Option<&str>) -> (PathBuf, MachineProfile) {
        let home = std::env::temp_dir().join(format!("cf4-machine-pin-{}", uuid::Uuid::new_v4()));
        let profile = MachineProfile {
            id: "box".to_owned(),
            label: "Box".to_owned(),
            ssh_target: "me@box".to_owned(),
            remote_home: None,
            remote_cf4: None,
            remote_shell: None,
            run_mode: MachineRunMode::User,
            last_host_id: pinned.map(str::to_owned),
            last_os: None,
            last_arch: None,
            last_seen_ms: None,
        };
        let mut registry = MachineRegistry::load(&home).unwrap();
        registry.upsert(profile.clone()).unwrap();
        registry.save(&home).unwrap();
        (home, profile)
    }

    fn saved_machine(home: &Path) -> MachineProfile {
        MachineRegistry::load(home).unwrap().find("box").unwrap().clone()
    }

    #[test]
    fn a_saved_machine_answering_as_another_host_is_refused_before_its_identity_is_overwritten() {
        let (home, profile) = home_with_machine(Some("host-a"));
        let saved = std::fs::read(home.join("machines.json")).unwrap();
        let why = accept_remote_hello(&home, &profile, &hello_from("host-b")).unwrap_err();
        assert!(why.contains("'host-a'") && why.contains("'host-b'") && why.contains("Machine Settings"), "{why}");
        assert_eq!(std::fs::read(home.join("machines.json")).unwrap(), saved);
        // A host that names no identity is not the saved one either.
        assert!(accept_remote_hello(&home, &profile, &hello_from("")).is_err());
        assert_eq!(std::fs::read(home.join("machines.json")).unwrap(), saved);
        // An update's activation records what the new host said; the pin is not moved either.
        record_machine_seen(&home, &profile.id, &hello_from("host-b"));
        assert_eq!(std::fs::read(home.join("machines.json")).unwrap(), saved);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_saved_machine_is_pinned_when_first_seen_and_taken_while_it_matches() {
        for pinned in [None, Some("")] {
            let (home, profile) = home_with_machine(pinned);
            accept_remote_hello(&home, &profile, &hello_from("host-a")).unwrap();
            let seen = saved_machine(&home);
            assert_eq!(seen.last_host_id.as_deref(), Some("host-a"));
            assert!(seen.last_seen_ms.is_some());
            std::fs::remove_dir_all(home).unwrap();
        }
        let (home, profile) = home_with_machine(Some("host-a"));
        accept_remote_hello(&home, &profile, &hello_from("host-a")).unwrap();
        let seen = saved_machine(&home);
        assert_eq!(seen.last_host_id.as_deref(), Some("host-a"));
        assert_eq!(seen.last_os.as_deref(), Some("linux"));
        assert!(seen.last_seen_ms.is_some());
        std::fs::remove_dir_all(home).unwrap();
    }

    fn active_identity() -> SessionIdentity {
        SessionIdentity { host_id: "host-a".to_owned(), boot_id: "boot-1".to_owned(), connection_gen: 3 }
    }

    /// Arm (explicit and auto_restore), Renew and Stop, each pinned to `host_id` and `boot_id`.
    fn desktop_controls(host_id: Option<&str>, boot_id: Option<&str>) -> [HostRequest; 4] {
        let (expected_host_id, expected_boot_id) = (host_id.map(str::to_owned), boot_id.map(str::to_owned));
        [
            HostRequest::DesktopSuperviseArm {
                expected_host_id: expected_host_id.clone(),
                expected_boot_id: expected_boot_id.clone(),
                ttl_ms: Some(3_000),
                auto_restore: false,
            },
            HostRequest::DesktopSuperviseArm {
                expected_host_id: expected_host_id.clone(),
                expected_boot_id: expected_boot_id.clone(),
                ttl_ms: Some(3_000),
                auto_restore: true,
            },
            HostRequest::DesktopSuperviseRenew {
                expected_host_id: expected_host_id.clone(),
                expected_boot_id: expected_boot_id.clone(),
                ttl_ms: Some(3_000),
            },
            HostRequest::DesktopLeaseForceStop { expected_host_id, expected_boot_id },
        ]
    }

    #[test]
    fn desktop_control_not_pinned_to_the_active_host_and_boot_is_refused_at_the_shell() {
        let active = active_identity();
        let unpinned = [
            (None, None),
            (None, Some("boot-1")),
            (Some("host-a"), None),
            (Some(""), Some("boot-1")),
            (Some("host-a"), Some("")),
            (Some("host-b"), Some("boot-1")),
            (Some("host-a"), Some("boot-2")),
        ];
        for (host_id, boot_id) in unpinned {
            for request in desktop_controls(host_id, boot_id) {
                for gen in [None, Some(3)] {
                    let why = validate_host_request_target(&request, &active, gen).unwrap_err();
                    assert!(why.contains("desktop control") && why.contains("not sent"), "{request:?}: {why}");
                }
            }
        }
        for request in desktop_controls(Some("host-a"), Some("boot-1")) {
            assert_eq!(validate_host_request_target(&request, &active, Some(3)), Ok(()));
            for stale in [2, 4] {
                let why = validate_host_request_target(&request, &active, Some(stale)).unwrap_err();
                assert!(why.contains(&format!("connection {stale}")) && why.contains("connection 3"), "{why}");
            }
        }
    }

    #[test]
    fn desktop_control_that_names_no_connection_is_refused_at_the_shell() {
        let active = active_identity();
        for request in desktop_controls(Some("host-a"), Some("boot-1")) {
            let why = validate_host_request_target(&request, &active, None).unwrap_err();
            assert!(why.contains("desktop control") && why.contains("connection") && why.contains("not sent"), "{why}");
        }
    }

    #[test]
    fn a_connection_that_proved_no_identity_takes_no_desktop_control() {
        let blank = SessionIdentity { host_id: String::new(), boot_id: String::new(), connection_gen: 1 };
        for request in desktop_controls(None, None).into_iter().chain(desktop_controls(Some(""), Some(""))) {
            for gen in [None, Some(1)] {
                assert!(validate_host_request_target(&request, &blank, gen).is_err(), "{request:?}");
            }
        }
    }

    #[test]
    fn other_requests_pass_the_shell_unless_made_for_another_connection() {
        let active = active_identity();
        for request in [HostRequest::Ping, HostRequest::DesktopLeaseStatus, HostRequest::HostCapabilitiesGet] {
            assert_eq!(validate_host_request_target(&request, &active, None), Ok(()));
            assert_eq!(validate_host_request_target(&request, &active, Some(3)), Ok(()));
            for stale in [2, 4] {
                assert!(validate_host_request_target(&request, &active, Some(stale)).is_err(), "{request:?}");
            }
        }
    }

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
