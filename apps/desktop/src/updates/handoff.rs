//! The local host handed over to an update (`UPD-18`): its open projects are paused, the host
//! is stopped and seen to be gone, the update is installed, and the next host this window
//! starts resumes those projects once.
//!
//! The projects are written to `<cf_home>/app/resume-after-update.json` *before* any of them is
//! closed, so a crash part-way still remembers them. Closing a project ends its terminals and
//! pauses it; nothing of its members' conversations is forgotten, so a Resume brings each
//! member back in the conversation it had. The marker is removed the moment it is read, before
//! anything is resumed: a marker that cannot be read, or a project that cannot be resumed, is
//! said once and never tried again on every start.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cf_base::time::{Clock as _, SystemClock};

use cf_host::session::{HelloOptions, HostHelloInfo, HostSession, SessionError};
use cf_host::updater::{assess_local_host_update, LocalUpdateReadiness, UpdatePlan, UPDATE_READINESS_CAPABILITY};
use cf_proto::{BoardCall, BoardReply, HostRequest, HostResponse};
use serde::{Deserialize, Serialize};

use super::manager::{HostCompatibilityView, UpdatePhase};
use super::prefs::write_private_atomic;

/// The schema of `resume-after-update.json` this version writes and reads.
pub const RESUME_MARKER_SCHEMA: u32 = 1;
/// A marker larger than this is not a list of project slugs.
const MAX_MARKER_BYTES: u64 = 256 * 1024;
/// How long a stopped host is given to be gone.
pub const HOST_DOWN_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a stopping host is asked whether it is still there.
const DOWN_POLL: Duration = Duration::from_millis(100);
/// How long one connection attempt is given to be answered.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the host is given to say which projects are open.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the host is given to close one project (end its terminals).
const CLOSE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the host is given to resume one project (start its members' terminals).
const RESUME_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the host is given to acknowledge `Shutdown`.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// The event a [`ResumeNotice`] is emitted as, once projects were resumed after an update.
pub const RESUME_NOTICE_EVENT: &str = "updates://resume-notice";

/// `<cf_home>/app/resume-after-update.json`: the projects to resume after an update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeMarker {
    pub schema: u32,
    pub projects: Vec<String>,
    pub saved_at_ms: u64,
}

/// A project that was to be resumed after the update and was not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedProjectResume {
    pub slug: String,
    pub reason: String,
}

/// What the window says, once, after resuming projects paused for an update.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeNotice {
    pub resumed: Vec<String>,
    pub failed: Vec<FailedProjectResume>,
    pub warning: Option<String>,
}

/// What stopping the local host for a restart or an update did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHostStopped {
    /// A host was running and is gone now.
    pub stopped: bool,
    /// The projects closed, to be resumed by the next host this window connects to.
    pub paused_projects: Vec<String>,
    /// What the person should know: a host whose projects could not be listed.
    pub note: Option<String>,
}

/// `<cf_home>/app/resume-after-update.json`.
pub fn resume_marker_path(cf_home: &Path) -> PathBuf {
    cf_home.join("app").join("resume-after-update.json")
}

/// `slugs` in their order, each once, without empty ones.
fn distinct_slugs(slugs: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    slugs
        .iter()
        .map(|slug| slug.trim())
        .filter(|slug| !slug.is_empty() && seen.insert(slug.to_owned()))
        .map(str::to_owned)
        .collect()
}

/// Saves `slugs` as the projects to resume, atomically and privately. With no slug, a marker
/// left from before is removed instead: an empty one is never written.
pub fn save_resume_marker(cf_home: &Path, slugs: &[String]) -> Result<(), String> {
    let path = resume_marker_path(cf_home);
    let projects = distinct_slugs(slugs);
    if projects.is_empty() {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("could not remove {}: {e}", path.display())),
        };
    }
    let marker = ResumeMarker { schema: RESUME_MARKER_SCHEMA, projects, saved_at_ms: SystemClock.now_ms() };
    let mut body =
        serde_json::to_vec_pretty(&marker).map_err(|e| format!("could not encode the projects to resume: {e}"))?;
    body.push(b'\n');
    write_private_atomic(&path, &body)
}

fn parse_marker(bytes: &[u8]) -> Result<Vec<String>, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| format!("not valid JSON: {e}"))?;
    match value.get("schema").and_then(serde_json::Value::as_u64) {
        Some(schema) if schema == u64::from(RESUME_MARKER_SCHEMA) => {}
        Some(schema) => return Err(format!("schema {schema}, where this version reads {RESUME_MARKER_SCHEMA}")),
        None => return Err("no schema number".to_owned()),
    }
    let marker: ResumeMarker = serde_json::from_value(value).map_err(|e| format!("not a list of projects: {e}"))?;
    Ok(distinct_slugs(&marker.projects))
}

/// Takes the projects to resume: reads `<cf_home>/app/resume-after-update.json` and removes
/// it, whatever it holds, before answering. `Ok(None)` when there is none (or another caller
/// took it first); `Err` when it could not be read, which is said once and never again.
pub fn take_resume_marker(cf_home: &Path) -> Result<Option<Vec<String>>, String> {
    let path = resume_marker_path(cf_home);
    let shown = path.display();
    let read = match File::open(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => Err(format!("could not open it: {e}")),
        Ok(file) => {
            let mut bytes = Vec::new();
            match file.take(MAX_MARKER_BYTES + 1).read_to_end(&mut bytes) {
                Ok(_) if bytes.len() as u64 > MAX_MARKER_BYTES => {
                    Err(format!("it is larger than {MAX_MARKER_BYTES} bytes"))
                }
                Ok(_) => Ok(bytes),
                Err(e) => Err(format!("could not read it: {e}")),
            }
        }
    };
    // Acted on once only: removed before anything it names is resumed. Gone already means
    // another caller took it, and resumes what it names.
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "The projects paused for the update were not resumed: {shown} could not be removed ({e}). \
                 Remove it, then resume the projects from the project list."
            ));
        }
    }
    let why_unread = |why: String| {
        format!(
            "The list of projects paused for the update ({shown}) could not be read ({why}) and was removed. \
             Resume the projects from the project list."
        )
    };
    let bytes = read.map_err(why_unread)?;
    let projects = parse_marker(&bytes).map_err(why_unread)?;
    Ok((!projects.is_empty()).then_some(projects))
}

/// Connects to whatever answers on `socket`, whatever its protocol. `Ok(None)` when nothing
/// listens there; `Err` when something does and gives no greeting in time.
async fn connect_any(socket: &Path, client: &str) -> Result<Option<(HostSession, HostResponse)>, String> {
    match tokio::time::timeout(PROBE_TIMEOUT, HostSession::connect_local_any(socket, HelloOptions::local(client))).await
    {
        Ok(Ok(pair)) => Ok(Some(pair)),
        Ok(Err(SessionError::Io(_))) => Ok(None),
        Ok(Err(why)) => Err(format!("the local host on {} did not greet this window: {why}", socket.display())),
        Err(_) => {
            Err(format!("the local host on {} did not greet this window within {PROBE_TIMEOUT:?}", socket.display()))
        }
    }
}

/// Waits until no host answers on `socket`, asking every 100 ms for at most `timeout`.
pub async fn wait_until_local_host_down(socket: &Path, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let attempt = HostSession::connect_local_any(socket, HelloOptions::local("window-handoff"));
        match tokio::time::timeout(left.min(PROBE_TIMEOUT), attempt).await {
            // Nothing listens: the host is gone.
            Ok(Err(SessionError::Io(_))) => return Ok(()),
            Ok(Ok((session, _))) => session.close(),
            // Something is there, still closing or not answering: asked again.
            Ok(Err(_)) | Err(_) => {}
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!(
                "the local host on {} still answers {}s after it was asked to stop. Stop it with: cf4 host stop; \
                 then try again",
                socket.display(),
                timeout.as_secs()
            ));
        }
        tokio::time::sleep(DOWN_POLL.min(left)).await;
    }
}

/// One call on the board as the person, bounded by `timeout`.
async fn board_call(
    session: &HostSession,
    project: Option<&str>,
    call: BoardCall,
    timeout: Duration,
) -> Result<BoardReply, String> {
    let request =
        HostRequest::Board { member: None, project: project.map(str::to_owned), call, session: None, op_id: None };
    match session.request_timeout(request, timeout).await {
        Ok(HostResponse::Board { reply, .. }) => Ok(*reply),
        Ok(HostResponse::Error { message, .. }) => Err(message),
        Ok(_) => Err("the host gave an unexpected answer".to_owned()),
        Err(SessionError::Timeout(_)) => Err(format!("no answer within {}s", timeout.as_secs())),
        Err(why) => Err(why.to_string()),
    }
}

/// The projects open on the host: what it says a restart would cut when it can say
/// (`"update-readiness"`), otherwise those not paused.
async fn open_projects(session: &HostSession, hello: &HostHelloInfo) -> Result<Vec<String>, String> {
    if hello.capabilities.iter().any(|c| c == UPDATE_READINESS_CAPABILITY) {
        if let Ok(HostResponse::UpdateReadiness { open_projects, .. }) =
            session.request_timeout(HostRequest::UpdateReadiness, LIST_TIMEOUT).await
        {
            return Ok(open_projects);
        }
    }
    match board_call(session, None, BoardCall::ProjectList, LIST_TIMEOUT).await? {
        BoardReply::Projects { projects } => {
            Ok(projects.into_iter().filter(|project| !project.paused).map(|project| project.slug).collect())
        }
        _ => Err("the host did not list its projects".to_owned()),
    }
}

/// The projects open on the local host, with nothing paused or stopped (`UPD-25`: Windows is
/// ending the window). Asked through `active`, the window's own connection to the local host,
/// when it has one; otherwise by connecting to `socket`, without starting a host. Empty when no
/// host runs there. The caller bounds the time it waits.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows ends a Store install this way; tested everywhere"))]
pub async fn open_local_projects(active: Option<&HostSession>, socket: &Path) -> Result<Vec<String>, String> {
    if let Some(session) = active.filter(|s| !s.is_closed()) {
        if let Some(hello) = session.hello_info() {
            return open_projects(session, hello).await.map(|open| distinct_slugs(&open));
        }
    }
    let Some((session, greeting)) = connect_any(socket, "window-session-end").await? else {
        return Ok(Vec::new());
    };
    let open = match HostHelloInfo::from_response(&greeting) {
        Some(hello) => open_projects(&session, &hello).await.map(|open| distinct_slugs(&open)),
        None => Err("the local host greeted this window in a way it does not know".to_owned()),
    };
    session.close();
    open
}

/// Pauses every open project of the local host on `socket` and stops it, then waits (at most
/// `timeout`) until it is gone. The open projects are saved to be resumed before any is closed.
///
/// With no host running nothing is done. A host of another protocol cannot list its projects:
/// it is stopped all the same, with a `note` that they will not be resumed. When a project
/// cannot be closed, the host is left running and only the projects already closed stay
/// saved: the next connection of this window resumes them.
pub async fn pause_and_stop_local_host(
    socket: &Path,
    cf_home: &Path,
    timeout: Duration,
) -> Result<LocalHostStopped, String> {
    let Some((session, greeting)) = connect_any(socket, "window-handoff").await? else {
        return Ok(LocalHostStopped::default());
    };
    let mut note = None;
    let open = match HostHelloInfo::from_response(&greeting) {
        Some(hello) => {
            let open = open_projects(&session, &hello).await.map_err(|why| {
                format!("Could not tell which projects are open on the local host ({why}); it was left running.")
            })?;
            // Saved before any is closed: a crash part-way still remembers them all.
            save_resume_marker(cf_home, &open).map_err(|why| {
                format!("Could not save the projects to resume ({why}); the local host was left running.")
            })?;
            distinct_slugs(&open)
        }
        None => {
            let said = match &greeting {
                HostResponse::Error { message, .. } => message.clone(),
                _ => "it greeted this window in a way it does not know".to_owned(),
            };
            note = Some(format!(
                "The local host could not list its projects ({said}), so none will be resumed by itself after \
                 the restart: resume them from the project list."
            ));
            Vec::new()
        }
    };

    let mut closed = Vec::new();
    for slug in &open {
        match board_call(&session, Some(slug), BoardCall::ProjectClose, CLOSE_TIMEOUT).await {
            Ok(BoardReply::ProjectClosed { .. }) => closed.push(slug.clone()),
            Ok(_) => return Err(close_failed(cf_home, slug, "the host gave an unexpected answer", &closed)),
            Err(why) => return Err(close_failed(cf_home, slug, &why, &closed)),
        }
    }

    // `Ok`, a host gone before it answered, or one slow to: seen to be gone, or not, below.
    if let Ok(HostResponse::Error { message, .. }) =
        session.request_timeout(HostRequest::Shutdown, SHUTDOWN_TIMEOUT).await
    {
        return Err(format!("The local host refused to stop: {message}. {}", resumed_on_reconnect(&closed)));
    }
    session.close();
    drop(session);
    wait_until_local_host_down(socket, timeout)
        .await
        .map_err(|why| format!("{why}. {}", resumed_on_reconnect(&closed)))?;
    Ok(LocalHostStopped { stopped: true, paused_projects: closed, note })
}

fn resumed_on_reconnect(closed: &[String]) -> String {
    if closed.is_empty() {
        "No project was paused.".to_owned()
    } else {
        format!("The projects paused ({}) are resumed when this window connects again.", closed.join(", "))
    }
}

/// A project could not be closed: only those already closed stay saved, to be resumed when
/// this window connects again; the host stays up.
fn close_failed(cf_home: &Path, slug: &str, why: &str, closed: &[String]) -> String {
    let saved = save_resume_marker(cf_home, closed);
    let mut said = format!("Could not pause the project {slug} ({why}); the local host was left running.");
    match saved {
        Ok(()) => {
            said.push(' ');
            said.push_str(&resumed_on_reconnect(closed));
        }
        Err(e) => {
            said.push_str(&format!(" The projects already paused ({}) could not be saved: {e}", closed.join(", ")))
        }
    }
    said
}

/// Resumes, once, the projects saved before an update. `None` when nothing was saved.
pub async fn consume_and_resume_projects(session: &HostSession, cf_home: &Path) -> Option<ResumeNotice> {
    let slugs = match take_resume_marker(cf_home) {
        Ok(None) => return None,
        Ok(Some(slugs)) => slugs,
        Err(why) => return Some(ResumeNotice { warning: Some(why), ..ResumeNotice::default() }),
    };
    let mut notice = ResumeNotice::default();
    let mut not_started = Vec::new();
    for slug in slugs {
        match board_call(session, Some(&slug), BoardCall::ProjectResume, RESUME_TIMEOUT).await {
            Ok(BoardReply::ProjectResumed { not_started: missing, .. }) => {
                for one in missing {
                    not_started.push(format!("@{} in {slug} ({})", one.member, one.why));
                }
                notice.resumed.push(slug);
            }
            Ok(_) => notice
                .failed
                .push(FailedProjectResume { slug, reason: "the host gave an unexpected answer".to_owned() }),
            Err(reason) => notice.failed.push(FailedProjectResume { slug, reason }),
        }
    }
    let mut warning = Vec::new();
    if !notice.failed.is_empty() {
        let listed: Vec<String> = notice.failed.iter().map(|f| format!("{} ({})", f.slug, f.reason)).collect();
        warning.push(format!("Could not resume {}: resume it from the project list.", listed.join("; ")));
    }
    if !not_started.is_empty() {
        warning.push(format!("Not started: {}.", not_started.join("; ")));
    }
    notice.warning = (!warning.is_empty()).then(|| warning.join(" "));
    Some(notice)
}

/// The one line the window shows for `notice`.
pub fn format_resume_notice(notice: &ResumeNotice) -> String {
    let mut said = Vec::new();
    match notice.resumed.as_slice() {
        [] => {}
        [one] => said.push(format!("Resumed {one} after the update, in its saved conversations.")),
        many => said.push(format!(
            "Resumed {} projects after the update, in their saved conversations: {}.",
            many.len(),
            many.join(", ")
        )),
    }
    if let Some(warning) = &notice.warning {
        said.push(warning.clone());
    }
    if said.is_empty() {
        "Nothing was paused for the update.".to_owned()
    } else {
        said.join(" ")
    }
}

// ---------------------------------------------------------------------------------------------
// What a restart of the local host would cut
// ---------------------------------------------------------------------------------------------

/// The release the local host is weighed against: the one on offer, or this window's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WantedRelease {
    pub version: String,
    pub min_protocol: u32,
    pub max_protocol: u32,
}

impl WantedRelease {
    /// The release `phase` offers. Its protocol range is the one the check found it to have
    /// against the host then (`RequiresHostRestart`), the protocol it shares with it
    /// (`Compatible`), or, unknown, this window's own. With nothing on offer: this window.
    pub fn from_phase(phase: &UpdatePhase, own_version: &str, own_range: (u32, u32)) -> Self {
        let offered = match phase {
            UpdatePhase::Available { version, in_app: true, host_compatibility, .. }
            | UpdatePhase::Downloading { version, host_compatibility, .. }
            | UpdatePhase::Ready { version, host_compatibility, .. } => Some((version, *host_compatibility)),
            _ => None,
        };
        let Some((version, compatibility)) = offered else {
            return Self { version: own_version.to_owned(), min_protocol: own_range.0, max_protocol: own_range.1 };
        };
        let (min_protocol, max_protocol) = match compatibility {
            HostCompatibilityView::RequiresHostRestart { update_min, update_max, .. } => (update_min, update_max),
            HostCompatibilityView::Compatible { negotiated } => (negotiated, negotiated),
            HostCompatibilityView::Unknown => own_range,
        };
        Self { version: version.clone(), min_protocol, max_protocol }
    }
}

/// The local host as the updater sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHostReadinessView {
    pub running: bool,
    pub host_version: Option<String>,
    pub min_protocol: Option<u32>,
    pub max_protocol: Option<u32>,
    pub wanted_version: String,
    pub plan: Option<UpdatePlan>,
    pub readiness: LocalUpdateReadiness,
}

/// Weighs the local host against `wanted`: through `active` (the window's own connection to
/// it) when there is one, otherwise by connecting to `socket` without starting a host.
pub async fn local_host_readiness(
    active: Option<&HostSession>,
    socket: &Path,
    wanted: &WantedRelease,
) -> LocalHostReadinessView {
    let mut view = LocalHostReadinessView {
        running: false,
        host_version: None,
        min_protocol: None,
        max_protocol: None,
        wanted_version: wanted.version.clone(),
        plan: None,
        readiness: LocalUpdateReadiness::default(),
    };
    if let Some(session) = active.filter(|s| !s.is_closed()) {
        if let Some(hello) = session.hello_info() {
            assess_into(&mut view, session, hello, wanted).await;
            return view;
        }
    }
    match connect_any(socket, "window-readiness").await {
        Ok(None) => {}
        Ok(Some((session, greeting))) => {
            view.running = true;
            match (HostHelloInfo::from_response(&greeting), greeting) {
                (Some(hello), _) => assess_into(&mut view, &session, &hello, wanted).await,
                (None, HostResponse::Error { message, .. }) => view.readiness.error = Some(message),
                (None, _) => view.readiness.error = Some("the host greeted in a way this window does not know".into()),
            }
            session.close();
        }
        Err(why) => {
            view.running = true;
            view.readiness.error = Some(why);
        }
    }
    view
}

async fn assess_into(
    view: &mut LocalHostReadinessView,
    session: &HostSession,
    hello: &HostHelloInfo,
    wanted: &WantedRelease,
) {
    let (plan, readiness) =
        assess_local_host_update(session, hello, &wanted.version, wanted.min_protocol, wanted.max_protocol).await;
    view.running = true;
    view.host_version = Some(hello.host_version.clone());
    view.min_protocol = Some(hello.min_protocol);
    view.max_protocol = Some(hello.max_protocol);
    view.plan = Some(plan);
    view.readiness = readiness;
}

/// The protocol range of the local host on `socket`, asked without starting one.
pub async fn probe_local_protocol(socket: &Path) -> Option<cf_host::desktop_feed::ProtocolRange> {
    let (session, greeting) = connect_any(socket, "window-probe").await.ok()??;
    session.close();
    let hello = HostHelloInfo::from_response(&greeting)?;
    Some(cf_host::desktop_feed::ProtocolRange { min: hello.min_protocol, max: hello.max_protocol })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use cf_base::env::Env;
    use cf_host::board::{BoardConfig, Leftovers};
    use cf_host::server::HostServer;

    use super::*;

    /// A fresh `<cf_home>` of the test's own, emptied before use. Short: a socket lives in it.
    fn scratch_home(test: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("cf4-hand-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap().block_on(future)
    }

    #[test]
    fn a_saved_marker_is_taken_once_deduplicated() {
        let home = scratch_home("roundtrip");
        save_resume_marker(&home, &strings(&["alpha", "beta", "alpha", "", "  ", "gamma"])).unwrap();
        let path = resume_marker_path(&home);
        let marker: ResumeMarker = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(marker.schema, RESUME_MARKER_SCHEMA);
        assert_eq!(marker.projects, strings(&["alpha", "beta", "gamma"]));
        assert!(marker.saved_at_ms > 0);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"savedAtMs\""), "camelCase on disk: {raw}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|name| name.contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        assert_eq!(take_resume_marker(&home).unwrap(), Some(strings(&["alpha", "beta", "gamma"])));
        assert!(!path.exists());
        assert_eq!(take_resume_marker(&home).unwrap(), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_empty_list_removes_a_marker_left_from_before() {
        let home = scratch_home("empty");
        save_resume_marker(&home, &strings(&["alpha"])).unwrap();
        save_resume_marker(&home, &strings(&["alpha", "beta"])).unwrap();
        assert_eq!(take_resume_marker(&home).unwrap(), Some(strings(&["alpha", "beta"])));
        save_resume_marker(&home, &strings(&["alpha"])).unwrap();
        save_resume_marker(&home, &strings(&["", " "])).unwrap();
        assert!(!resume_marker_path(&home).exists());
        // Nothing to remove is no error.
        save_resume_marker(&home, &[]).unwrap();
        assert_eq!(take_resume_marker(&home).unwrap(), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_bad_marker_is_removed_on_the_first_take_and_said_once() {
        let home = scratch_home("corrupt");
        let path = resume_marker_path(&home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for bad in [
            &b"{not json"[..],
            br#"{"schema":2,"projects":["a"],"savedAtMs":1}"#,
            br#"{"projects":["a"],"savedAtMs":1}"#,
            br#"{"schema":1,"projects":"a","savedAtMs":1}"#,
            &[0xff, 0xfe, 0x00][..],
        ] {
            std::fs::write(&path, bad).unwrap();
            let why = take_resume_marker(&home).unwrap_err();
            assert!(why.contains("could not be read") && why.contains("was removed"), "{why}");
            assert!(!path.exists(), "removed on the first take");
            assert_eq!(take_resume_marker(&home).unwrap(), None, "never said again");
        }
        // An empty list in a good file is nothing to resume.
        std::fs::write(&path, br#"{"schema":1,"projects":[],"savedAtMs":1}"#).unwrap();
        assert_eq!(take_resume_marker(&home).unwrap(), None);
        assert!(!path.exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_notice_reads_as_one_line() {
        let one = ResumeNotice { resumed: strings(&["alpha"]), ..ResumeNotice::default() };
        assert_eq!(format_resume_notice(&one), "Resumed alpha after the update, in its saved conversations.");
        let mixed = ResumeNotice {
            resumed: strings(&["alpha", "beta"]),
            failed: vec![FailedProjectResume { slug: "ghost".into(), reason: "no such project".into() }],
            warning: Some("Could not resume ghost (no such project): resume it from the project list.".into()),
        };
        assert_eq!(
            format_resume_notice(&mixed),
            "Resumed 2 projects after the update, in their saved conversations: alpha, beta. \
             Could not resume ghost (no such project): resume it from the project list."
        );
        assert_eq!(format_resume_notice(&ResumeNotice::default()), "Nothing was paused for the update.");
        let json = serde_json::to_value(&mixed).unwrap();
        assert_eq!(json["failed"][0]["slug"], "ghost");
        assert!(json.get("warning").is_some());
    }

    #[test]
    fn the_wanted_release_is_the_offered_one_or_this_windows() {
        let own = ("4.0.0-alpha.6", (16, 17));
        let idle = UpdatePhase::Idle { up_to_date_version: None };
        assert_eq!(
            WantedRelease::from_phase(&idle, own.0, own.1),
            WantedRelease { version: "4.0.0-alpha.6".into(), min_protocol: 16, max_protocol: 17 }
        );
        let ready = |host_compatibility| UpdatePhase::Ready {
            version: "4.0.0-alpha.7".into(),
            pub_date: String::new(),
            notes: String::new(),
            page_url: String::new(),
            file_path: PathBuf::from("x"),
            file_size: 1,
            sha256: String::new(),
            host_compatibility,
            install_error: None,
        };
        let restart = HostCompatibilityView::RequiresHostRestart {
            running_min: 16,
            running_max: 17,
            update_min: 18,
            update_max: 19,
        };
        assert_eq!(
            WantedRelease::from_phase(&ready(restart), own.0, own.1),
            WantedRelease { version: "4.0.0-alpha.7".into(), min_protocol: 18, max_protocol: 19 }
        );
        let shared = HostCompatibilityView::Compatible { negotiated: 17 };
        assert_eq!(WantedRelease::from_phase(&ready(shared), own.0, own.1).min_protocol, 17);
        let unknown = WantedRelease::from_phase(&ready(HostCompatibilityView::Unknown), own.0, own.1);
        assert_eq!((unknown.min_protocol, unknown.max_protocol), (16, 17));
    }

    // -----------------------------------------------------------------------------------------
    // A real host, in this process, on a socket of the test's own
    // -----------------------------------------------------------------------------------------

    fn noop_program() -> String {
        if cfg!(windows) {
            Env::from_process().text("COMSPEC").unwrap_or(r"C:\Windows\System32\cmd.exe").to_owned()
        } else {
            "/usr/bin/true".to_owned()
        }
    }

    fn noop_args() -> Vec<String> {
        if cfg!(windows) {
            vec!["/C".to_owned(), "exit".to_owned(), "0".to_owned()]
        } else {
            Vec::new()
        }
    }

    /// A harness whose terminal ends as it starts, so offline handoff tests never launch a real CLI.
    struct NoopHarness;

    impl cf_harness::Harness for NoopHarness {
        fn id(&self) -> &'static str {
            "noop"
        }

        fn flags(&self) -> &'static [cf_harness::Flag] {
            &[]
        }

        fn launch(&self, _member: &cf_harness::MemberLaunch<'_>) -> cf_harness::LaunchSpec {
            cf_harness::LaunchSpec {
                program: noop_program(),
                args: noop_args(),
                env: Vec::new(),
                files: Vec::new(),
                door: cf_harness::DeliveryDoor::TypedLine { enter_after_ms: 250 },
                status: cf_harness::StatusSource {
                    settle_ms: 400,
                    first_turn_within_ms: 0,
                    passive_permission_block: None,
                },
                briefed: true,
                conversation: cf_harness::Named::NotKept,
            }
        }
    }

    fn board_config(home: &Path) -> BoardConfig {
        let home_str = home.to_string_lossy().into_owned();
        let env = Env::from_pairs([
            ("HOME", home_str.as_str()),
            ("USERPROFILE", home_str.as_str()),
            ("CONSENSFLOW4_HOME", home_str.as_str()),
            ("PATH", ""),
        ]);
        BoardConfig {
            ledger_path: home.join("board.sqlite3"),
            launches_root: home.join("launches"),
            cf4: PathBuf::from(noop_program()),
            env,
            harnesses: vec![Arc::new(NoopHarness)],
            leftovers: Leftovers::ListOnly,
        }
    }

    async fn add_project_with_chief(session: &HostSession, home: &Path, name: &str) -> String {
        let dir = home.join("work").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let added = person(
            session,
            None,
            BoardCall::ProjectStart {
                sessions: Vec::new(),
                dir: dir.to_string_lossy().into_owned(),
                name: Some(name.into()),
                members: vec![cf_proto::board::MemberSpec {
                    name: "chief".into(),
                    role: cf_proto::MemberRole::Chief,
                    tier: None,
                    harness: "noop".into(),
                    model: None,
                    effort: None,
                    read: None,
                    args: Vec::new(),
                    is_consensus_coordinator: false,
                    in_consensus: false,
                }],
                specs: None,
            },
        )
        .await;
        let BoardReply::ProjectStarted { project, .. } = added else {
            panic!("not started: {added:?}");
        };
        let stopped_chief = person(session, Some(&project.slug), BoardCall::MemberStop { name: "chief".into() }).await;
        assert!(matches!(stopped_chief, BoardReply::MemberStopped { .. }), "{stopped_chief:?}");
        project.slug
    }

    /// Starts a host with a board on `home`, and waits until it answers.
    async fn start_host(home: &Path, socket: &Path) -> tokio::task::JoinHandle<()> {
        let server = Arc::new(HostServer::new(socket).with_board(board_config(home)));
        let task = tokio::spawn(async move {
            let _ = server.run().await;
        });
        for _ in 0..200 {
            if HostSession::connect_local(socket, HelloOptions::local("t")).await.is_ok() {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the test host never answered on {}", socket.display());
    }

    async fn person(session: &HostSession, project: Option<&str>, call: BoardCall) -> BoardReply {
        board_call(session, project, call, Duration::from_secs(20)).await.unwrap()
    }

    async fn listed(session: &HostSession) -> Vec<(String, bool)> {
        let BoardReply::Projects { projects } = person(session, None, BoardCall::ProjectList).await else {
            panic!("no project list");
        };
        let mut all: Vec<_> = projects.into_iter().map(|p| (p.slug, p.paused)).collect();
        all.sort();
        all
    }

    #[test]
    fn a_host_is_paused_stopped_and_its_projects_resumed_once_on_the_next() {
        let home = scratch_home("live");
        let socket = home.join("h.sock");
        block_on(async {
            // Nothing running: nothing done, nothing saved.
            let none = pause_and_stop_local_host(&socket, &home, HOST_DOWN_TIMEOUT).await.unwrap();
            assert_eq!(none, LocalHostStopped::default());
            assert!(!resume_marker_path(&home).exists());

            let first = start_host(&home, &socket).await;
            let (session, hello) = HostSession::connect_local(&socket, HelloOptions::local("t")).await.unwrap();
            assert!(hello.capabilities.iter().any(|c| c == UPDATE_READINESS_CAPABILITY));
            let mut slugs = Vec::new();
            for name in ["alpha", "beta", "gamma"] {
                slugs.push(add_project_with_chief(&session, &home, name).await);
            }
            // The third is closed by the person: it is not to be resumed.
            let closed = person(&session, Some(&slugs[2]), BoardCall::ProjectClose).await;
            assert!(matches!(closed, BoardReply::ProjectClosed { .. }), "{closed:?}");

            // The window's readiness view sees the same host.
            let wanted = WantedRelease { version: "9.9.9".into(), min_protocol: 1, max_protocol: u32::MAX };
            let view = local_host_readiness(None, &socket, &wanted).await;
            assert!(view.running && view.readiness.known(), "{view:?}");
            let mut open = view.readiness.open_projects.clone();
            open.sort();
            assert_eq!(open, vec![slugs[0].clone(), slugs[1].clone()]);
            assert!(probe_local_protocol(&socket).await.is_some());
            drop(session);

            let stopped = pause_and_stop_local_host(&socket, &home, HOST_DOWN_TIMEOUT).await.unwrap();
            assert!(stopped.stopped && stopped.note.is_none(), "{stopped:?}");
            let mut paused = stopped.paused_projects.clone();
            paused.sort();
            assert_eq!(paused, vec![slugs[0].clone(), slugs[1].clone()]);
            // Gone, truly: nothing answers, and the host's own task has ended.
            wait_until_local_host_down(&socket, Duration::from_millis(1)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), first).await.unwrap().unwrap();
            assert!(probe_local_protocol(&socket).await.is_none());
            let view = local_host_readiness(None, &socket, &wanted).await;
            assert!(!view.running && view.plan.is_none());

            // The marker holds the closed projects; a project gone meanwhile is added to it.
            let mut saved = paused.clone();
            saved.push("ghost".to_owned());
            save_resume_marker(&home, &saved).unwrap();

            // The next host: every project opens paused, the saved ones are resumed once.
            let second = start_host(&home, &socket).await;
            let (session, _) = HostSession::connect_local(&socket, HelloOptions::local("t")).await.unwrap();
            assert!(listed(&session).await.iter().all(|(_, paused)| *paused));
            let notice = consume_and_resume_projects(&session, &home).await.unwrap();
            let mut resumed = notice.resumed.clone();
            resumed.sort();
            assert_eq!(resumed, paused);
            assert_eq!(notice.failed.len(), 1, "{notice:?}");
            assert_eq!(notice.failed[0].slug, "ghost");
            assert!(notice.warning.as_deref().unwrap().contains("ghost"), "{notice:?}");
            assert!(!resume_marker_path(&home).exists(), "the marker is gone despite the failure");
            let now = listed(&session).await;
            let expected: Vec<(String, bool)> = {
                let mut all = vec![(slugs[0].clone(), false), (slugs[1].clone(), false), (slugs[2].clone(), true)];
                all.sort();
                all
            };
            assert_eq!(now, expected);
            assert_eq!(consume_and_resume_projects(&session, &home).await, None, "resumed once only");

            // A marker that cannot be read is a warning once, resumes nothing, and is gone.
            std::fs::write(resume_marker_path(&home), b"[]").unwrap();
            let notice = consume_and_resume_projects(&session, &home).await.unwrap();
            assert!(notice.resumed.is_empty() && notice.failed.is_empty(), "{notice:?}");
            assert!(format_resume_notice(&notice).contains("could not be read"), "{notice:?}");
            assert_eq!(consume_and_resume_projects(&session, &home).await, None);

            // Stopped without resuming: an empty list leaves no marker.
            let none_open: Vec<String> = Vec::new();
            for slug in &slugs[..2] {
                let _ = person(&session, Some(slug), BoardCall::ProjectClose).await;
            }
            drop(session);
            let stopped = pause_and_stop_local_host(&socket, &home, HOST_DOWN_TIMEOUT).await.unwrap();
            assert_eq!(stopped.paused_projects, none_open);
            assert!(stopped.stopped);
            assert!(!resume_marker_path(&home).exists());
            tokio::time::timeout(Duration::from_secs(5), second).await.unwrap().unwrap();
        });
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A host of another protocol, on `socket`: it refuses every `Hello`, as such a host does,
    /// and stops on `Shutdown`. Counts what else it is asked.
    #[cfg(unix)]
    fn start_incompatible_host(socket: &Path) -> std::thread::JoinHandle<usize> {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::os::unix::net::UnixListener;

        use cf_host::server::WireFrame;

        let listener = UnixListener::bind(socket).unwrap();
        std::thread::spawn(move || {
            let mut other_requests = 0;
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                while let Some(Ok(line)) = lines.next() {
                    let WireFrame::Request { id, req } = serde_json::from_str(&line).unwrap() else {
                        continue;
                    };
                    let (res, stop) = match req {
                        HostRequest::Hello { .. } => (
                            HostResponse::Error {
                                code: "protocol-mismatch".into(),
                                message: "this host speaks protocol 99..=99".into(),
                            },
                            false,
                        ),
                        HostRequest::Shutdown => (HostResponse::Ok, true),
                        _ => {
                            other_requests += 1;
                            (
                                HostResponse::Error {
                                    code: "handshake-required".into(),
                                    message: "hello handshake is required as the first request".into(),
                                },
                                false,
                            )
                        }
                    };
                    let mut out = serde_json::to_string(&WireFrame::Response { id, res }).unwrap();
                    out.push('\n');
                    let _ = stream.write_all(out.as_bytes());
                    if stop {
                        return other_requests;
                    }
                }
            }
            other_requests
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_host_of_another_protocol_is_stopped_with_a_note_and_nothing_saved() {
        let home = scratch_home("other");
        let socket = home.join("h.sock");
        // A marker left from before is not taken for this host's projects, nor removed.
        save_resume_marker(&home, &strings(&["earlier"])).unwrap();
        let host = start_incompatible_host(&socket);
        block_on(async {
            let wanted = WantedRelease { version: "9.9.9".into(), min_protocol: 1, max_protocol: 2 };
            let view = local_host_readiness(None, &socket, &wanted).await;
            assert!(view.running && view.plan.is_none(), "{view:?}");
            assert!(view.readiness.error.as_deref().unwrap().contains("protocol 99"), "{view:?}");
            assert!(probe_local_protocol(&socket).await.is_none());

            let stopped = pause_and_stop_local_host(&socket, &home, HOST_DOWN_TIMEOUT).await.unwrap();
            assert!(stopped.stopped && stopped.paused_projects.is_empty(), "{stopped:?}");
            let note = stopped.note.unwrap();
            assert!(note.contains("protocol 99") && note.contains("resume them from the project list"), "{note}");
        });
        assert_eq!(host.join().unwrap(), 0, "only Hello and Shutdown were asked of it");
        assert_eq!(take_resume_marker(&home).unwrap(), Some(strings(&["earlier"])));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn waiting_for_a_host_that_stays_up_ends_with_a_clear_refusal() {
        let home = scratch_home("stays");
        let socket = home.join("h.sock");
        block_on(async {
            let host = start_host(&home, &socket).await;
            let why = wait_until_local_host_down(&socket, Duration::from_millis(300)).await.unwrap_err();
            assert!(why.contains("still answers") && why.contains("cf4 host stop"), "{why}");
            let stopped = pause_and_stop_local_host(&socket, &home, HOST_DOWN_TIMEOUT).await.unwrap();
            assert!(stopped.stopped);
            tokio::time::timeout(Duration::from_secs(5), host).await.unwrap().unwrap();
        });
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_open_projects_are_listed_for_the_end_of_a_session_without_pausing_any() {
        let home = scratch_home("sessend");
        let socket = home.join("h.sock");
        block_on(async {
            // No host: nothing is open, and none is started.
            assert_eq!(open_local_projects(None, &socket).await.unwrap(), Vec::<String>::new());
            assert!(probe_local_protocol(&socket).await.is_none());

            let host = start_host(&home, &socket).await;
            let (session, _) = HostSession::connect_local(&socket, HelloOptions::local("t")).await.unwrap();
            let mut slugs = Vec::new();
            for name in ["alpha", "beta"] {
                slugs.push(add_project_with_chief(&session, &home, name).await);
            }
            let _ = person(&session, Some(&slugs[1]), BoardCall::ProjectClose).await;
            let before = listed(&session).await;

            // Through the window's own connection, and through a connection of its own.
            assert_eq!(open_local_projects(Some(&session), &socket).await.unwrap(), vec![slugs[0].clone()]);
            assert_eq!(open_local_projects(None, &socket).await.unwrap(), vec![slugs[0].clone()]);
            // A closed connection of the window's is not asked: the socket is.
            let closed = HostSession::connect_local(&socket, HelloOptions::local("t")).await.unwrap().0;
            closed.close();
            closed.closed().await;
            assert_eq!(open_local_projects(Some(&closed), &socket).await.unwrap(), vec![slugs[0].clone()]);
            // Nothing was paused, and nothing was saved: only listed.
            assert_eq!(listed(&session).await, before);
            assert!(!resume_marker_path(&home).exists());

            drop(session);
            let stopped = pause_and_stop_local_host(&socket, &home, HOST_DOWN_TIMEOUT).await.unwrap();
            assert!(stopped.stopped);
            tokio::time::timeout(Duration::from_secs(5), host).await.unwrap().unwrap();
        });
        let _ = std::fs::remove_dir_all(&home);
    }
}
