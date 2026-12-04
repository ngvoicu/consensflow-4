//! `cf4 doctor`: content-free diagnostic report (`ARCH-10`).
//!
//! Reports versions, OS/arch, socket/pipe health, SQLite layout/integrity, active pane & grant
//! counts, recent log warning/error counts, and harness installation status. Strictly content-free:
//! never prints prompts, messages, task titles, transcripts, PTY output, or environment values.

use std::fmt::Write as _;
use std::path::Path;

use cf_base::env::Env;
use cf_host::HostClient;
use cf_proto::{HostRequest, HostResponse, PROTOCOL_VERSION};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub cf4_version: String,
    pub protocol_version: u32,
    pub os: String,
    pub arch: String,
    pub home_dir: Option<String>,
    pub socket_path: String,
    pub host: HostDiag,
    pub ledger: LedgerDiag,
    pub logs: LogsDiag,
    pub harnesses: Vec<HarnessDiag>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostDiag {
    pub reachable: bool,
    pub host_version: Option<String>,
    pub host_pid: Option<u32>,
    pub active_panes: Option<usize>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerDiag {
    pub path: Option<String>,
    pub exists: bool,
    pub schema_version: Option<i64>,
    pub expected_schema_version: i64,
    pub integrity_ok: Option<bool>,
    pub integrity_detail: Option<String>,
    pub projects_count: Option<i64>,
    pub open_tasks_count: Option<i64>,
    pub active_run_grants: Option<i64>,
    pub pending_handoffs: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogsDiag {
    pub host_log_path: Option<String>,
    pub host_log_bytes: u64,
    pub recent_warn_count: u64,
    pub recent_error_count: u64,
    pub host_stderr_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct HarnessDiag {
    pub id: String,
    pub program: String,
    pub installed: bool,
}

pub fn collect(env: &Env, socket: &Path, runtime: &tokio::runtime::Runtime) -> DoctorReport {
    let home = env.cf_home();
    let host = runtime.block_on(check_host(socket));
    let ledger = check_ledger(home.as_deref());
    let logs = check_logs(home.as_deref());
    let mut harnesses: Vec<HarnessDiag> = cf_harness::all()
        .into_iter()
        .map(|h| HarnessDiag {
            id: h.id().to_owned(),
            program: h.program().to_owned(),
            installed: cf_host::found::program(env, h.program()).is_some(),
        })
        .collect();
    harnesses.sort_by(|a, b| a.id.cmp(&b.id));

    DoctorReport {
        cf4_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: PROTOCOL_VERSION,
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        home_dir: home.map(|p| p.to_string_lossy().into_owned()),
        socket_path: socket.to_string_lossy().into_owned(),
        host,
        ledger,
        logs,
        harnesses,
    }
}

async fn check_host(socket: &Path) -> HostDiag {
    match HostClient::connect(socket, "cf4 doctor").await {
        Ok((client, hello)) => {
            let (host_version, host_pid) = match hello {
                HostResponse::Hello { host_version, host_pid, .. } => (Some(host_version), Some(host_pid)),
                _ => (None, None),
            };
            let active_panes = match client.request(HostRequest::PaneList).await {
                Ok(HostResponse::PaneList { panes }) => Some(panes.iter().filter(|p| p.alive).count()),
                _ => None,
            };
            HostDiag { reachable: true, host_version, host_pid, active_panes, error: None }
        }
        Err(why) => HostDiag {
            reachable: false,
            host_version: None,
            host_pid: None,
            active_panes: None,
            error: Some(why.to_string()),
        },
    }
}

fn check_ledger(home: Option<&Path>) -> LedgerDiag {
    let expected = cf_ledger::SCHEMA_VERSION;
    let Some(path) = home.map(|h| h.join("board.sqlite3")) else {
        return LedgerDiag {
            path: None,
            exists: false,
            schema_version: None,
            expected_schema_version: expected,
            integrity_ok: None,
            integrity_detail: None,
            projects_count: None,
            open_tasks_count: None,
            active_run_grants: None,
            pending_handoffs: None,
            error: Some("home directory unknown".to_owned()),
        };
    };
    let path_str = path.to_string_lossy().into_owned();
    if !path.exists() {
        return LedgerDiag {
            path: Some(path_str),
            exists: false,
            schema_version: None,
            expected_schema_version: expected,
            integrity_ok: None,
            integrity_detail: None,
            projects_count: None,
            open_tasks_count: None,
            active_run_grants: None,
            pending_handoffs: None,
            error: None,
        };
    }
    match cf_ledger::inspect_readonly(&path) {
        Ok(h) => LedgerDiag {
            path: Some(path_str),
            exists: true,
            schema_version: Some(h.schema_version),
            expected_schema_version: h.expected_schema_version,
            integrity_ok: Some(h.integrity_ok),
            integrity_detail: Some(h.integrity_detail),
            projects_count: Some(h.projects_count),
            open_tasks_count: Some(h.open_tasks_count),
            active_run_grants: Some(h.active_run_grants),
            pending_handoffs: Some(h.pending_handoffs),
            error: None,
        },
        Err(err) => LedgerDiag {
            path: Some(path_str),
            exists: true,
            schema_version: None,
            expected_schema_version: expected,
            integrity_ok: Some(false),
            integrity_detail: None,
            projects_count: None,
            open_tasks_count: None,
            active_run_grants: None,
            pending_handoffs: None,
            error: Some(err.to_string()),
        },
    }
}

fn check_logs(home: Option<&Path>) -> LogsDiag {
    let Some(home) = home else {
        return LogsDiag {
            host_log_path: None,
            host_log_bytes: 0,
            recent_warn_count: 0,
            recent_error_count: 0,
            host_stderr_bytes: 0,
        };
    };
    let stats = cf_host::log::inspect_logs(home);
    LogsDiag {
        host_log_path: Some(stats.host_log_path.to_string_lossy().into_owned()),
        host_log_bytes: stats.host_log_bytes,
        recent_warn_count: stats.recent_warn_count,
        recent_error_count: stats.recent_error_count,
        host_stderr_bytes: stats.host_stderr_bytes,
    }
}

pub fn render(report: &DoctorReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "ConsensFlow 4 doctor  (cf4 {}, protocol {}, {}/{})",
        report.cf4_version, report.protocol_version, report.os, report.arch
    );
    let _ = writeln!(out, "  Home:     {}", report.home_dir.as_deref().unwrap_or("(unset)"));
    let _ = writeln!(out, "  Socket:   {}", report.socket_path);
    if report.host.reachable {
        let _ = writeln!(
            out,
            "  Host:     reachable (version {}, pid {}, active panes: {})",
            report.host.host_version.as_deref().unwrap_or("?"),
            report.host.host_pid.map_or_else(|| "?".to_owned(), |p| p.to_string()),
            report.host.active_panes.map_or_else(|| "?".to_owned(), |n| n.to_string()),
        );
    } else {
        let _ = writeln!(out, "  Host:     not reachable ({})", report.host.error.as_deref().unwrap_or("unknown"));
    }
    if let Some(err) = &report.ledger.error {
        let _ = writeln!(out, "  Ledger:   error ({err})");
    } else if !report.ledger.exists {
        let _ = writeln!(out, "  Ledger:   not created yet ({})", report.ledger.path.as_deref().unwrap_or("?"));
    } else {
        let _ = writeln!(
            out,
            "  Ledger:   layout {}/{}  integrity={}  projects={}  open_tasks={}  active_grants={}  pending_handoffs={}",
            report.ledger.schema_version.unwrap_or(0),
            report.ledger.expected_schema_version,
            report.ledger.integrity_detail.as_deref().unwrap_or("?"),
            report.ledger.projects_count.unwrap_or(0),
            report.ledger.open_tasks_count.unwrap_or(0),
            report.ledger.active_run_grants.unwrap_or(0),
            report.ledger.pending_handoffs.unwrap_or(0),
        );
    }
    let _ = writeln!(
        out,
        "  Logs:     host.log={} bytes (warns={}, errors={}), host-stderr.log={} bytes",
        report.logs.host_log_bytes,
        report.logs.recent_warn_count,
        report.logs.recent_error_count,
        report.logs.host_stderr_bytes,
    );
    let harnesses: Vec<String> = report
        .harnesses
        .iter()
        .map(|h| format!("{}={}", h.id, if h.installed { "installed" } else { "missing" }))
        .collect();
    let _ = writeln!(out, "  Harnesses: {}", harnesses.join(", "));
    out
}
