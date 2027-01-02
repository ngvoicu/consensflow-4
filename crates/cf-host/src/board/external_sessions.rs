//! Read-only import probes. Only the identity, verified locator and history cursor leave
//! this module. Never include a harness response, record content or settings in an error.
use std::fs;
use std::io::{BufRead, BufReader, Read, Write as _};

use cf_ledger::ExternalSession;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::*;

const UNKNOWN: &str = "cannot verify this session store. Check its location and permissions";
const ABSENT: &str = "session not found on this host. Check the ID and harness";
const WRONG: &str = "this session belongs to a different project folder";
const CONFLICT: &str =
    "remove conflicting session, prompt, hook or configuration arguments before continuing a session";
const LIMIT: &str = "session lookup exceeded its time, file count or size limit";
const CHANGED: &str =
    "the imported session changed or could not be verified. Restore the original session or switch explicitly";
/// How long a session may be looked for. Reading through the log found is not held to it: a
/// session grows for as long as it is continued, and would one day not start again.
const TIME: Duration = Duration::from_secs(4);
const MAX_FILES: usize = 60_000;
const MAX_HEADER: usize = 1024 * 1024;
/// The most text read out of a compressed log: a small file may hold any amount. Codex's longest here
/// are some 300 MiB.
const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;

type Probe<T> = Result<T, &'static str>;

#[derive(Default)]
pub(super) struct Imports {
    dir: Option<String>,
    pub(super) seats: Vec<(String, ExternalSession)>,
}

impl Imports {
    pub(super) fn check_dir(&self, dir: &str) -> Result<(), BoardError> {
        if self.dir.as_deref().is_some_and(|was| was != dir) {
            return Err(refused(WRONG));
        }
        Ok(())
    }
}

/// A short-lived result carried by a single start request. Never cache it on a seat.
#[derive(Clone)]
pub(super) struct ImportCheck {
    session: ExternalSession,
    owner: said::Owner,
    dir: PathBuf,
    args: Vec<String>,
    run: Option<i64>,
    result: Probe<()>,
    pub(super) last_used: Option<cf_harness::record::LastUsed>,
}

impl std::fmt::Debug for ImportCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportCheck").field("result", &self.result).finish_non_exhaustive()
    }
}

impl ImportCheck {
    pub(super) fn validate(&self, ledger: &Ledger, member: &Member, cwd: &Path) -> Probe<()> {
        self.result?;
        if self.owner != said::Owner::of(member)
            || self.dir != cwd
            || member.args != self.args
            || !member.standing()
            || member.harness != self.session.harness
            || ledger.latest_standing_run(member.id).map_err(|_| CHANGED)? != self.run
            || ledger.external_session_get(member.id).map_err(|_| CHANGED)?.as_ref() != Some(&self.session)
            || !matches!(
                ledger.conversation_of(member.id, None),
                Ok(Some((harness, id))) if harness == self.session.harness && id == self.session.session_id
            )
        {
            return Err(CHANGED);
        }
        Ok(())
    }
}

impl BoardRuntime {
    /// The resolver has already verified the new seat before the creation transaction.
    pub(super) fn start_added(self: &Arc<Self>, member: &Member, imports: &Imports) {
        let key = PaneKey::own(member.id);
        let Some((_, session)) = imports.seats.iter().find(|(seat, _)| seat == &member.name) else {
            self.start_pane(member, key);
            return;
        };
        let check = ImportCheck {
            session: session.clone(),
            owner: said::Owner::of(member),
            dir: PathBuf::from(imports.dir.as_deref().unwrap_or_default()),
            args: member.args.clone(),
            run: self.board.ledger().latest_standing_run(member.id).ok().flatten(),
            result: Ok(()),
            last_used: None,
        };
        self.start_pane_with(member, key, None, lifecycle::ConvCheck::Imported(Box::new(check)));
    }

    /// Check the full record, including any external command, with the turn released.
    pub(super) fn check_import_off_turn(&self, member: &Member, session: ExternalSession) -> Option<ImportCheck> {
        let ledger = self.board.ledger();
        let project = ledger.project(member.project_id).ok()??;
        let dir = PathBuf::from(&project.dir);
        let run = ledger.latest_standing_run(member.id).ok()?;
        let result = self.reopen_import(member, &dir, &session);
        let last_used = if result.is_ok() && member.model_name.is_some() {
            self.recorded_model(member, &session.session_id)
        } else {
            None
        };
        Some(ImportCheck {
            session,
            owner: said::Owner::of(member),
            dir,
            args: member.args.clone(),
            run,
            result,
            last_used,
        })
    }
}

fn supplied(id: &str) -> bool {
    !id.trim().is_empty() || id.chars().any(char::is_control)
}

pub(super) fn check_args(adapter: &dyn Harness, args: &[String]) -> Probe<()> {
    // These can override the host's session choice, change the working directory,
    // disable its role hooks or start a different (possibly noninteractive) mode.
    const OVERRIDES: &[&str] = &[
        "resume",
        "fork",
        "--",
        "-r",
        "-c",
        "-C",
        "-p",
        "-e",
        "--last",
        "--continue",
        "--resume",
        "--fork",
        "--conversation",
        "--session",
        "--session-id",
        "--no-session",
        "--fork-session",
        "--config",
        "--settings",
        "--setting-sources",
        "--hooks",
        "--hook",
        "--profile",
        "--cd",
        "--cwd",
        "--export",
        "--process-model",
        "--prompt-file",
        "--print",
        "--cloud",
        "--extension",
        "--no-extensions",
        "--no-session-persistence",
        "--config-dir",
        "--config-file",
        "--hooks-dir",
        "--hook-settings",
        "--no-hooks",
        "--plugin-dir",
        "--bare",
        "--disable-slash-commands",
        "--agents",
        "--agent",
        "--instructions",
        "--prompt",
        "--resume-session-at",
        "--remote",
        "--worktree",
        "--workspace",
        "--workspace-root",
        "--dangerously-bypass-hook-trust",
        "--disable",
        "--system-prompt",
        "--system-prompt-file",
        "--append-system-prompt",
        "--append-system-prompt-file",
        "--mcp-config",
        "--strict-mcp-config",
    ];
    let conflicts = args.iter().any(|arg| {
        let option = arg.split('=').next().unwrap_or_default();
        OVERRIDES.contains(&option)
            || (option == "--session-dir" && adapter.id() != "pi")
            || ["-c", "-r", "-C"].iter().any(|flag| arg.starts_with(flag))
    });
    if conflicts || adapter.names_a_conversation(args) {
        return Err(CONFLICT);
    }
    Ok(())
}

impl BoardRuntime {
    /// Resolve stores before taking the board's turn. The engine arbitrates racing claims
    /// inside the same transaction that creates the members.
    pub(super) fn prepare_imports(
        &self,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) -> Result<Imports, BoardError> {
        let mut imports = Imports::default();
        let mut seats = HashSet::new();
        let mut claims = HashSet::new();
        let mut add = |dir: &str, name: &str, harness: &str, args: &[String], raw: &str| -> Result<(), BoardError> {
            if !seats.insert(name.to_owned()) {
                return Err(refused("a member may continue only one session"));
            }
            if !supplied(raw) {
                return Ok(());
            }
            let id = cf_harness::validate_external_session_id(harness, raw).map_err(refused)?;
            if !claims.insert((harness.to_owned(), id.clone()))
                || self.board.ledger().external_session_find_claim(harness, &id)?.is_some()
            {
                return Err(refused("this session is already claimed by another member"));
            }
            let session =
                self.probe_session(dir, harness, args, &id).map_err(|why| refused(format!("@{name}: {why}")))?;
            imports.dir = Some(dir.to_owned());
            imports.seats.push((name.to_owned(), session));
            Ok(())
        };
        match call {
            BoardCall::ProjectStart { dir, members, sessions, .. } if !sessions.is_empty() => {
                if caller != &Caller::Person {
                    return Err(BoardError::NotAllowed("only the owner can import a session".into()));
                }
                let dir = self.project_folder(dir)?;
                // The Consensus Coordinator takes no place of the Counsels'.
                if sessions.len() > MemberRole::Chief.slot_cap() + MemberRole::Counsel.slot_cap() + 1 {
                    return Err(refused(
                        "a project supports a session for its Chief, up to twelve Counsels and the Consensus Coordinator",
                    ));
                }
                for spec in sessions {
                    let member = members
                        .iter()
                        .find(|m| m.name == spec.member)
                        .ok_or_else(|| refused("a session ID names an unknown team member"))?;
                    if !matches!(member.role, MemberRole::Chief | MemberRole::Counsel) {
                        return Err(refused("only Chief and Counsel may continue an existing session"));
                    }
                    add(&dir, &member.name, &member.harness, &member.args, &spec.session_id)?;
                }
            }
            BoardCall::MemberAdd { name, harness, args, role, session_id: Some(id), .. } if supplied(id) => {
                if caller != &Caller::Person {
                    return Err(BoardError::NotAllowed("only the owner can import a session".into()));
                }
                if *role != MemberRole::Counsel {
                    return Err(refused("only a new Counsel may continue a session on this board"));
                }
                add(&self.project_for(caller, project)?.dir, name, harness, args, id)?;
            }
            _ => {}
        }
        Ok(imports)
    }

    pub(super) fn probe_session(&self, dir: &str, harness: &str, args: &[String], id: &str) -> Probe<ExternalSession> {
        let (locator, boundary) = match self.find_session(dir, harness, args, id)? {
            Found::Log(path) => {
                let (offset, digest) = digest_at_import(&path)?;
                (Some(path.into_os_string().into_string().map_err(|_| UNKNOWN)?), Boundary::Log { offset, digest })
            }
            Found::Agy(cursor) => (None, Boundary::Agy(cursor)),
            Found::Devin => (None, Boundary::Devin { after_ms: self.wall_now().as_u64() }),
        };
        Ok(ExternalSession {
            harness: harness.into(),
            session_id: id.into(),
            locator,
            history_boundary: Some(serde_json::to_string(&boundary).map_err(|_| UNKNOWN)?),
            created_at_ms: self.board.now(),
        })
    }

    /// The session as its harness's store has it now, seen to be of this project's folder.
    fn find_session(&self, dir: &str, harness: &str, args: &[String], id: &str) -> Probe<Found> {
        let adapter = self.harnesses.get(harness).ok_or("this harness is unavailable on the target host")?;
        check_args(adapter.as_ref(), args)?;
        let cwd = cf_base::paths::canonical(dir).map_err(|_| WRONG)?;
        let folders = crate::history::Folders::of(&self.cfg.env).ok_or(UNKNOWN)?;
        let env = folders.host_env();
        let end = Instant::now() + TIME;
        match harness {
            "devin" => {
                devin(&self.cfg.env, adapter.as_ref(), &cwd, id, end)?;
                Ok(Found::Devin)
            }
            "agy" => {
                let root = env
                    .path("ANTIGRAVITY_APP_DATA_DIR")
                    .unwrap_or_else(|| env.profile_or_home().join(".gemini/antigravity-cli"));
                agy(&root, &cwd, id, end).map(Found::Agy)
            }
            "claude" | "codex" | "muse" | "pi" => {
                let path = locate(&env, &cwd, harness, args, id, end)?;
                let mut head = Vec::new();
                open_either(&path)?.take(MAX_HEADER as u64).read_to_end(&mut head).map_err(file_error)?;
                check_header(harness, id, &cwd, &String::from_utf8_lossy(&head))?;
                Ok(Found::Log(path))
            }
            _ => Err(UNKNOWN),
        }
    }

    /// The saved pointer is authoritative even on recovery or a forced fresh start.
    fn reopen_import(&self, member: &Member, cwd: &Path, import: &ExternalSession) -> Probe<()> {
        let pointer = self.board.ledger().conversation_of(member.id, None).map_err(|_| CHANGED)?;
        if !member.standing()
            || member.harness != import.harness
            || cf_harness::validate_external_session_id(&member.harness, &import.session_id)?.as_str()
                != import.session_id
            || !matches!(pointer,Some((h,id)) if h==import.harness && id==import.session_id)
        {
            return Err(CHANGED);
        }
        let found = self.find_session(cwd.to_str().ok_or(WRONG)?, &member.harness, &member.args, &import.session_id)?;
        match (boundary(import)?, found) {
            (Boundary::Log { offset, digest }, Found::Log(path)) => {
                if uncompressed(&path) != uncompressed(Path::new(import.locator.as_deref().ok_or(CHANGED)?)) {
                    return Err(CHANGED);
                }
                verify_prefix(&mut open_either(&path)?, offset, &digest)
            }
            (Boundary::Agy(saved), Found::Agy(now)) if now >= saved => Ok(()),
            (Boundary::Devin { .. }, Found::Devin) => Ok(()),
            _ => Err(CHANGED),
        }
    }
}

/// Where the harness's own store has a session.
enum Found {
    Log(PathBuf),
    Agy(AgyCursor),
    Devin,
}

fn folder(raw: &str, cwd: &Path) -> Probe<()> {
    if !Path::new(raw).is_absolute() || cf_base::paths::canonical(raw).as_deref().ok() != Some(cwd) {
        return Err(WRONG);
    }
    Ok(())
}

fn file_error(err: std::io::Error) -> &'static str {
    match err.kind() {
        std::io::ErrorKind::NotFound => ABSENT,
        std::io::ErrorKind::FileTooLarge => LIMIT,
        _ => UNKNOWN,
    }
}

/// As `Path::is_file`, which says no of one that is gone: that one may be there in its other form.
fn is_file(path: &Path) -> Probe<bool> {
    fs::metadata(path).map(|found| found.is_file()).map_err(file_error)
}

/// Resolve relative to the configured store, never through an entry pointing outside it.
fn regular(root: &Path, path: &Path) -> Probe<PathBuf> {
    let relative = path.strip_prefix(root).map_err(|_| UNKNOWN)?;
    let base = cf_base::paths::canonical(root).map_err(file_error)?;
    let real = cf_base::paths::canonical(path).map_err(file_error)?;
    if real != base.join(relative) || !real.starts_with(&base) || !is_file(&real)? {
        return Err(UNKNOWN);
    }
    Ok(real)
}

fn pi_dir(env: &cf_harness::HostEnv<'_>, cwd: &Path, args: &[String]) -> Probe<PathBuf> {
    let resolve = |value: &str| {
        if value.is_empty() {
            return Err(CONFLICT);
        }
        let path = cf_base::paths::from_home(value, Some(env.home)).unwrap_or_else(|| PathBuf::from(value));
        Ok(cwd.join(path))
    };
    let mut explicit = None;
    for (i, arg) in args.iter().enumerate() {
        let value = if arg == "--session-dir" {
            Some(args.get(i + 1).ok_or(CONFLICT)?.as_str())
        } else {
            arg.strip_prefix("--session-dir=")
        };
        if let Some(value) = value {
            if explicit.is_some() || value.starts_with('-') {
                return Err(CONFLICT);
            }
            explicit = Some(resolve(value)?);
        }
    }
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Some(dir) = env.path("PI_CODING_AGENT_SESSION_DIR") {
        return resolve(dir.to_str().ok_or(UNKNOWN)?);
    }
    let agent = env.path("PI_CODING_AGENT_DIR").unwrap_or_else(|| env.home.join(".pi/agent"));
    for root in [cwd.join(".pi"), agent.clone()] {
        let path = root.join("settings.json");
        match regular(&root, &path) {
            Err(ABSENT) => continue,
            Err(e) => return Err(e),
            Ok(path) => {
                let mut bytes = Vec::new();
                fs::File::open(path)
                    .map_err(file_error)?
                    .take(MAX_HEADER as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(file_error)?;
                if bytes.len() > MAX_HEADER {
                    return Err(LIMIT);
                }
                let settings: Value = serde_json::from_slice(&bytes).map_err(|_| UNKNOWN)?;
                if let Some(dir) = settings.get("sessionDir") {
                    return resolve(dir.as_str().ok_or(UNKNOWN)?);
                }
            }
        }
    }
    Ok(agent.join("sessions"))
}

fn locate(
    env: &cf_harness::HostEnv<'_>,
    cwd: &Path,
    harness: &str,
    args: &[String],
    id: &str,
    end: Instant,
) -> Probe<PathBuf> {
    let (root, depth) = match harness {
        "claude" => {
            let root = env.path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| env.home.join(".claude")).join("projects");
            let encoded = cwd.to_str().ok_or(WRONG)?.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
            return regular(&root, &root.join(encoded).join(format!("{id}.jsonl")));
        }
        "codex" => (cf_harness::codex::record::sessions_dir(env), 3),
        "muse" => (cf_harness::muse::record::sessions_dir(env), 3),
        "pi" => (pi_dir(env, cwd, args)?, 1),
        _ => return Err(UNKNOWN),
    };
    let root = cf_base::paths::canonical(root).map_err(file_error)?;
    let mut dirs = vec![(root.clone(), 0)];
    let mut seen = 0;
    let mut found: Option<PathBuf> = None;
    let pi_suffix = format!("_{id}.jsonl");

    while let Some((dir, level)) = dirs.pop() {
        for entry in fs::read_dir(dir).map_err(file_error)? {
            seen += 1;
            if seen > MAX_FILES || Instant::now() >= end {
                return Err(LIMIT);
            }
            let entry = entry.map_err(file_error)?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let kind = match entry.file_type().map_err(file_error) {
                Err(ABSENT) => continue,
                kind => kind?,
            };
            if level < depth && kind.is_dir() {
                if harness == "pi"
                    || (name.len() == if level == 0 { 4 } else { 2 } && name.bytes().all(|b| b.is_ascii_digit()))
                {
                    dirs.push((entry.path(), level + 1));
                }
                continue;
            }
            let path = match harness {
                "pi" if name.ends_with(&pi_suffix) && name.len() > pi_suffix.len() => entry.path(),
                "codex"
                    if level == 3
                        && name.is_ascii()
                        && cf_harness::codex::record::rollout_thread_id(name.strip_suffix(".zst").unwrap_or(name))
                            == Some(id) =>
                {
                    entry.path()
                }
                "muse" if level == 3 && name == id => entry.path().join("session.jsonl"),
                _ => continue,
            };
            let path = match either(&path, |log| regular(&root, log)) {
                // Gone since the folder was listed.
                Err(ABSENT) => continue,
                path => path?,
            };
            found = Some(match found {
                None => path,
                // The one log, seen both ways while Codex puts one in the place of the other.
                Some(other) if uncompressed(&other) == uncompressed(&path) => path,
                Some(_) => {
                    return Err("multiple session records match this ID. Resolve the duplicate before continuing")
                }
            });
        }
    }
    found.ok_or(ABSENT)
}

fn check_header(harness: &str, id: &str, cwd: &Path, head: &str) -> Probe<()> {
    for line in head.lines().filter(|s| !s.trim().is_empty()).take(128) {
        if harness == "codex" {
            let (found, dir, _) = cf_harness::codex::record::session_meta(line).ok_or(UNKNOWN)?;
            if found != id {
                return Err(UNKNOWN);
            }
            return folder(&dir, cwd);
        }
        let row: Value = serde_json::from_str(line).map_err(|_| UNKNOWN)?;
        match harness {
            "claude" => {
                if row["isSidechain"] == true || row.get("agentId").is_some_and(|v| !v.is_null()) {
                    return Err(UNKNOWN);
                }
                if row.get("cwd").is_none() {
                    continue;
                }
                if row["sessionId"] != id {
                    return Err(UNKNOWN);
                }
            }
            "pi" => {
                if row["type"] != "session" || row["id"] != id {
                    return Err(UNKNOWN);
                }
            }
            "muse" => {
                if row["payload_type"] != "runtime.session.metadata" {
                    continue;
                }
                if row["stream"]["id"] != id || row["stream"]["kind"].as_str().is_some_and(|k| k != "session") {
                    return Err(UNKNOWN);
                }
                return folder(row["payload"]["record"]["workspace_root"].as_str().ok_or(UNKNOWN)?, cwd);
            }
            _ => return Err(UNKNOWN),
        }
        return folder(row["cwd"].as_str().ok_or(UNKNOWN)?, cwd);
    }
    Err(UNKNOWN)
}

/// Mirror the harness parser: a zero following a positive step starts a new
/// trajectory. Repeated snapshots in the original trajectory remain private.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct AgyCursor {
    segment: u64,
    first_step: u64,
}

impl AgyCursor {
    fn observe(&mut self, line: &str) -> Probe<Option<(u64, u64)>> {
        /// Only this of a line is kept: a tool's output in one may be of any length.
        #[derive(Deserialize)]
        struct Row {
            #[serde(default)]
            step_index: Value,
        }
        let row: Row = serde_json::from_str(line).map_err(|_| UNKNOWN)?;
        let Some(step) = row.step_index.as_u64() else { return Ok(None) };
        if step == 0 && self.first_step > 1 {
            self.segment += 1;
            self.first_step = 0;
        }
        self.first_step = self.first_step.max(step.checked_add(1).ok_or(UNKNOWN)?);
        Ok(Some((self.segment, step)))
    }
}

fn agy(root: &Path, cwd: &Path, id: &str, end: Instant) -> Probe<AgyCursor> {
    use rusqlite::{Connection, OpenFlags};
    let open = |path: PathBuf| -> Probe<Connection> {
        let path = regular(root, &path)?;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(|_| UNKNOWN)?;
        db.progress_handler(1_000, Some(move || Instant::now() >= end)).map_err(|_| UNKNOWN)?;
        db.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH, 1024 * 1024).map_err(|_| UNKNOWN)?;
        db.busy_timeout(Duration::from_millis(100)).map_err(|_| UNKNOWN)?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;").map_err(|_| UNKNOWN)?;
        Ok(db)
    };
    let db = open(root.join("conversation_summaries.db"))?;
    let (uris, count): (String, u32) = db
        .query_row(
            "SELECT workspace_uris,step_count FROM conversation_summaries WHERE conversation_id=?1
         AND COALESCE(parent_conversation_id,'')='' AND COALESCE(nesting_depth,0)=0
         AND length(CAST(workspace_uris AS BLOB))<=65536",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| UNKNOWN)?;
    let uris: Vec<String> = serde_json::from_str(&uris).map_err(|_| UNKNOWN)?;
    if !uris.iter().any(|uri| {
        reqwest::Url::parse(uri)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .and_then(|p| cf_base::paths::canonical(p).ok())
            .as_deref()
            == Some(cwd)
    }) {
        return Err(WRONG);
    }
    let db = open(root.join("conversations").join(format!("{id}.db")))?;
    let next: u32 = db
        .query_row(
            "SELECT (SELECT COALESCE(MAX(idx)+1,0) FROM steps) FROM trajectory_meta WHERE cascade_id=?1 LIMIT 1",
            [id],
            |row| row.get(0),
        )
        .map_err(|_| UNKNOWN)?;
    let mut cursor = AgyCursor::default();
    let transcript = root.join("brain").join(id).join(".system_generated/logs/transcript_full.jsonl");
    match regular(root, &transcript) {
        Ok(path) => {
            for line in lines_of(&path)? {
                cursor.observe(&line?)?;
            }
        }
        Err(ABSENT) => {}
        Err(why) => return Err(why),
    }
    // Database counts can include previous trajectories. Only use them before
    // the first reset, including when the transcript has not yet been flushed.
    if cursor.segment == 0 {
        cursor.first_step = cursor.first_step.max(u64::from(count.max(next)));
    }
    Ok(cursor)
}

fn devin(env: &Env, adapter: &dyn Harness, cwd: &Path, id: &str, end: Instant) -> Probe<()> {
    use cf_process::{Heard, Program};
    let found = find_program(env, adapter.program()).ok_or(UNKNOWN)?;
    let binary = adapter.resolve_executable(found).map_err(|_| UNKNOWN)?;
    let mut command =
        Program::new(binary).clear_env().cwd(cwd).args(["list", "--process-model", "in-process", "--format", "json"]);
    for (name, value) in env.iter() {
        if !verify_access::private_variable(name) {
            command = command.env(name, value);
        }
    }
    let mut child = command.env("PATH", crate::found::programs_path(env)).converse().map_err(|_| UNKNOWN)?;
    child.close_input();
    let mut output = String::new();
    let complete = loop {
        if Instant::now() >= end {
            break false;
        }
        match child.hear(end.saturating_duration_since(Instant::now())) {
            Heard::Line(line) => {
                if line.len() + output.len() > 4 * MAX_HEADER {
                    break false;
                }
                output.push_str(&line);
                output.push('\n');
            }
            Heard::Ended => break child.finished_within(end.saturating_duration_since(Instant::now())),
            Heard::Nothing => break false,
        }
    };
    let result = child.end();
    if !complete {
        return Err(LIMIT);
    }
    if !result.by_itself || result.code != Some(0) {
        return Err(UNKNOWN);
    }
    let entries: Vec<Value> = serde_json::from_str(&output).map_err(|_| UNKNOWN)?;
    let mut matches = entries.iter().filter(|row| row["id"] == id);
    let entry = matches.next().ok_or(ABSENT)?;
    if matches.next().is_some() {
        return Err(UNKNOWN);
    }
    folder(entry["working_directory"].as_str().ok_or(UNKNOWN)?, cwd)
}

#[derive(Serialize, Deserialize)]
enum Boundary {
    Log { offset: u64, digest: String },
    Agy(AgyCursor),
    Devin { after_ms: u64 },
}

fn boundary(session: &ExternalSession) -> Probe<Boundary> {
    serde_json::from_str(session.history_boundary.as_deref().ok_or(CHANGED)?).map_err(|_| CHANGED)
}

/// How many bytes `log` has, and their hash, without ever holding them.
fn digest(mut log: impl Read) -> Probe<(u64, String)> {
    let mut hash = Sha256::new();
    let len = std::io::copy(&mut log, &mut hash).map_err(file_error)?;
    Ok((len, format!("{:x}", hash.finalize())))
}

/// The [`digest`] of `log` in the form it is there. Both are there while Codex puts one in the place of
/// the other, and hold the same. Where they do not, neither is taken: once the other alone was left, what
/// only it holds would be told as said since the import.
fn digest_at_import(log: &Path) -> Probe<(u64, String)> {
    let plain = uncompressed(log);
    let digest_of = |form: &Path| match open_log(form).and_then(digest) {
        Err(ABSENT) => Ok(None),
        found => found.map(Some),
    };
    match (digest_of(&plain)?, digest_of(&plain.with_added_extension("zst"))?) {
        (Some(plain), Some(compressed)) if plain != compressed => {
            Err("the plain and the compressed (.zst) record of this session differ. Resolve the duplicate before \
                 continuing")
        }
        (Some(found), _) | (None, Some(found)) => Ok(found),
        // The plain one may have taken the other's place between the two looks.
        (None, None) => digest_of(&plain)?.ok_or(ABSENT),
    }
}

/// Reads `log` past its first `offset` bytes, which are to be those that were there at the import.
fn verify_prefix(log: &mut impl Read, offset: u64, hash: &str) -> Probe<()> {
    let (len, found) = digest(log.take(offset))?;
    if len != offset || found != hash {
        return Err(CHANGED);
    }
    Ok(())
}

/// A log by the name it has uncompressed. Codex compresses one it has not used for a week
/// (`….jsonl.zst`), and puts the plain one back as it resumes it: the same log either way.
fn uncompressed(log: &Path) -> PathBuf {
    if log.extension().is_some_and(|ext| ext == "zst") {
        log.with_extension("")
    } else {
        log.to_owned()
    }
}

/// Gives `look`'s answer for `log` as it is there now: plain, else compressed. The plain one is looked
/// at again last, as it may have taken the other's place between the two looks.
fn either<T>(log: &Path, look: impl Fn(&Path) -> Probe<T>) -> Probe<T> {
    let plain = uncompressed(log);
    let compressed = plain.with_added_extension("zst");
    let mut looks = [&plain, &compressed, &plain].into_iter().map(|log| look(log));
    looks.find(|seen| !matches!(seen, Err(ABSENT))).unwrap_or(Err(ABSENT))
}

fn open_either(log: &Path) -> Probe<Box<dyn Read>> {
    either(log, open_log)
}

/// Reads no more than `left` bytes of `log`. One that goes on is an error and no end: an end would be
/// taken for the log's own.
struct Capped<R> {
    log: R,
    left: u64,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let read = self.log.read(into)?;
        self.left = self.left.checked_sub(read as u64).ok_or(std::io::ErrorKind::FileTooLarge)?;
        Ok(read)
    }
}

fn open_log(path: &Path) -> Probe<Box<dyn Read>> {
    open_log_within(path, MAX_UNPACKED)
}

fn open_log_within(path: &Path, most_unpacked: u64) -> Probe<Box<dyn Read>> {
    if cf_base::paths::canonical(path).map_err(file_error)? != path || !is_file(path)? {
        return Err(UNKNOWN);
    }
    let file = fs::File::open(path).map_err(file_error)?;
    if path.extension().is_some_and(|ext| ext == "zst") {
        let log = crate::history::Decompressed::of(BufReader::new(file)).map_err(file_error)?;
        return Ok(Box::new(Capped { log, left: most_unpacked }));
    }
    Ok(Box::new(file))
}

/// The lines of a log that hold anything, one at a time.
fn lines_of(path: &Path) -> Probe<impl Iterator<Item = Probe<String>>> {
    let lines = BufReader::new(open_log(path)?).lines();
    Ok(lines.map(|line| line.map_err(file_error)).filter(|line| !matches!(line, Ok(line) if line.trim().is_empty())))
}

/// What an imported session's record has since the import, as the board copies it.
pub(crate) fn imported_record(
    session: &ExternalSession,
    harness: &dyn Harness,
    place: &cf_harness::record::RecordPlace<'_>,
) -> Result<(String, bool), crate::history::Unread> {
    record_since_import(session, harness, place, said::COPY_MOST)
}

/// Filter before parsing, including snapshots used for handover and the last reply. Of what was
/// recorded since the import, its last `most` bytes, with whether anything before them was left out.
pub(super) fn record_since_import(
    session: &ExternalSession,
    harness: &dyn Harness,
    place: &cf_harness::record::RecordPlace<'_>,
    most: u64,
) -> Result<(String, bool), crate::history::Unread> {
    let filtered = || -> Probe<(String, bool)> {
        let mut since = crate::history::Tail::of(most);
        match boundary(session)? {
            Boundary::Log { offset, digest } => {
                let mut log = open_either(Path::new(session.locator.as_deref().ok_or(CHANGED)?))?;
                verify_prefix(&mut log, offset, &digest)?;
                std::io::copy(&mut log, &mut since).map_err(file_error)?;
            }
            Boundary::Agy(saved) => {
                let root = place
                    .env
                    .path("ANTIGRAVITY_APP_DATA_DIR")
                    .unwrap_or_else(|| place.env.profile_or_home().join(".gemini/antigravity-cli"));
                let path = crate::history::record_location(harness, place, &session.session_id).map_err(|_| UNKNOWN)?;
                let mut cursor = AgyCursor::default();
                for line in lines_of(&regular(&root, &path)?)? {
                    let line = line?;
                    if cursor.observe(&line)?.is_some_and(|position| position >= (saved.segment, saved.first_step)) {
                        writeln!(since, "{line}").map_err(file_error)?;
                    }
                }
            }
            // One document, written anew whole: it is read whole or not at all.
            Boundary::Devin { after_ms } => {
                let path = crate::history::record_location(harness, place, &session.session_id).map_err(|_| UNKNOWN)?;
                let root = place.launch_dir.and_then(Path::parent).ok_or(UNKNOWN)?;
                let mut text = String::new();
                let export = open_log(&regular(root, &path)?)?;
                export.take(said::COPY_MOST + 1).read_to_string(&mut text).map_err(file_error)?;
                if text.len() as u64 > said::COPY_MOST {
                    return Err(LIMIT);
                }
                let mut export: Value = serde_json::from_str(&text).map_err(|_| UNKNOWN)?;
                if export["session_id"] != session.session_id {
                    return Err(CHANGED);
                }
                export["steps"].as_array_mut().ok_or(UNKNOWN)?.retain(|step| {
                    step["timestamp"].as_str().and_then(cf_harness::record::iso_ms).is_some_and(|ms| ms > after_ms)
                });
                return Ok((serde_json::to_string(&export).map_err(|_| UNKNOWN)?, false));
            }
        }
        Ok(since.text())
    };
    filtered().map_err(|why| crate::history::Unread::Why(why.into()))
}

pub(super) fn member_record(
    ledger: &Ledger,
    member_id: i64,
    harness: &dyn Harness,
    place: &cf_harness::record::RecordPlace<'_>,
    name: &str,
    most: u64,
) -> Result<(String, bool), crate::history::Unread> {
    if ledger
        .imported_elsewhere(member_id, harness.id(), name)
        .map_err(|_| crate::history::Unread::Why(CHANGED.into()))?
    {
        return Err(crate::history::Unread::Why(CHANGED.into()));
    }
    match ledger
        .session_boundary(member_id, harness.id(), name)
        .map_err(|_| crate::history::Unread::Why(CHANGED.into()))?
    {
        Some(session) => record_since_import(&session, harness, place, most),
        None => crate::history::record_text(harness, place, name, most),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compressed(text: &str) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(text.as_bytes(), ruzstd::encoding::CompressionLevel::Fastest)
    }

    /// A log cut short where the cap is would be kept as one of that length, and what is private after
    /// it told as said since the import.
    #[test]
    fn a_compressed_log_past_the_cap_is_refused_and_never_taken_to_end_there() {
        let tmp = tempfile::tempdir().unwrap();
        let log = cf_base::paths::canonical(tmp.path()).unwrap().join("rollout.jsonl.zst");
        let text = "one line of it\n".repeat(10_000);
        let len = text.len() as u64;
        // The cap is on all of its frames together.
        fs::write(&log, [compressed(&text[..90_000]), compressed(&text[90_000..])].concat()).unwrap();
        let within = |most| open_log_within(&log, most).unwrap();
        let (_, hash) = digest(text.as_bytes()).unwrap();

        assert_eq!(digest(within(len)), Ok((len, hash.clone())));
        assert_eq!(verify_prefix(&mut within(len), len, &hash), Ok(()));
        for most in [len - 1, 1, 0] {
            assert_eq!(digest(within(most)), Err(LIMIT), "{most}");
            assert_eq!(verify_prefix(&mut within(most), len, &hash), Err(LIMIT), "{most}");
        }
    }

    /// Codex compresses a log, or puts it back, in the middle of a look at it.
    #[test]
    fn a_log_swapped_for_its_other_form_between_two_looks_is_found() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = cf_base::paths::canonical(tmp.path()).unwrap().join("rollout.jsonl");
        let packed = plain.with_added_extension("zst");
        let put = |form: &Path| fs::write(form, if form == plain { b"said".to_vec() } else { compressed("said") });
        for (from, to) in [(&plain, &packed), (&packed, &plain)] {
            for swapped_after in 0..3 {
                put(from).unwrap();
                let _ = fs::remove_file(to);
                let looks = std::cell::Cell::new(0);
                let swap = || {
                    put(to).unwrap();
                    fs::remove_file(from).unwrap();
                };
                let found = either(from, |log| {
                    if looks.replace(looks.get() + 1) == swapped_after {
                        swap();
                    }
                    open_log(log)
                });
                let mut text = String::new();
                found.unwrap().read_to_string(&mut text).unwrap();
                assert_eq!(text, "said", "{from:?} swapped after {swapped_after} looks");
            }
        }
        for form in [&plain, &packed] {
            let _ = fs::remove_file(form);
        }
        assert_eq!(open_either(&plain).err(), Some(ABSENT));
        assert_eq!(is_file(&plain), Err(ABSENT), "gone is not the same as no file");
    }
}
