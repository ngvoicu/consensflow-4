#![allow(clippy::print_stdout)]

use std::path::Path;
use std::time::Duration;

use cf_panes::{PaneConfig, PaneError, PaneEvent, PaneHandle};
use cf_proto::{BlockedKind, Osc7501Record, ProgramState};

struct LiveProbeSpec {
    label: &'static str,
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    auto_enter_on_trust_osc: bool,
    auto_enter_at_ms: Option<u64>,
    wait_secs: u64,
}

struct LiveProbeResult {
    statuses: Vec<Osc7501Record>,
    osc7501_queries: u32,
    da1_queries: u32,
    dsr_queries: u32,
    byte_count: usize,
    tail: String,
}

fn which(bin: &str) -> Option<String> {
    let env = cf_base::env::Env::from_process();
    let path = env.os("PATH")?;
    for dir in std::env::split_paths(path) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand.to_string_lossy().to_string());
        }
    }
    None
}

async fn run_live_probe(spec: LiveProbeSpec, cwd: &Path) -> Result<LiveProbeResult, PaneError> {
    let mut cfg = PaneConfig::new(spec.program, cwd.to_string_lossy().to_string());
    cfg.args = spec.args;
    cfg.env = spec.env;
    cfg.cols = 120;
    cfg.rows = 40;

    let pane = PaneHandle::spawn(cfg)?;
    let mut rx = pane.subscribe();
    let start = tokio::time::Instant::now();
    let mut statuses = Vec::new();
    let mut sent_enter = false;

    while start.elapsed() < Duration::from_secs(spec.wait_secs) {
        if !sent_enter {
            if let Some(ms) = spec.auto_enter_at_ms {
                if start.elapsed() >= Duration::from_millis(ms) {
                    let _ = pane.write_input(b"\r");
                    sent_enter = true;
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(150)) => {}
            ev = rx.recv() => {
                match ev {
                    Ok(PaneEvent::StatusChanged { root: Some(rec), .. }) => {
                        println!(
                            "  [{}] +{:04}ms OSC7501 -> {rec:?}",
                            spec.label,
                            start.elapsed().as_millis()
                        );
                        if spec.auto_enter_on_trust_osc
                            && !sent_enter
                            && rec.state == ProgramState::Blocked
                            && rec.kind == Some(BlockedKind::Permission)
                        {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            let _ = pane.write_input(b"\r");
                            sent_enter = true;
                        }
                        let is_done = rec.state == ProgramState::Done;
                        statuses.push(rec);
                        if is_done {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            break;
                        }
                    }
                    Ok(PaneEvent::Exited { exit_code, .. }) => {
                        println!("  [{}] exited code={exit_code:?}", spec.label);
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    let snap = pane.snapshot();
    let replay = pane.replay_since(None);
    let text = String::from_utf8_lossy(&replay.bytes);
    let stripped: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    let tail: String = stripped
        .chars()
        .rev()
        .take(350)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    pane.kill();
    tokio::time::sleep(Duration::from_millis(150)).await;

    Ok(LiveProbeResult {
        statuses,
        osc7501_queries: snap.osc7501_queries_seen,
        da1_queries: snap.da1_queries_seen,
        dsr_queries: snap.dsr_queries_seen,
        byte_count: replay.bytes.len(),
        tail,
    })
}

fn to_strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
#[ignore = "V0-02 live zero-token startup/echo PTY probe against installed harnesses"]
async fn v0_02_osc7501_handshake_safe() {
    let tmp = tempfile::tempdir().unwrap();
    let scratch_work = tmp.path().join("work");
    std::fs::create_dir_all(&scratch_work).unwrap();

    if let Some(muse) = which("muse") {
        let muse_home = tmp.path().join("muse_home");
        std::fs::create_dir_all(&muse_home).unwrap();
        let res = run_live_probe(
            LiveProbeSpec {
                label: "muse-echo",
                program: muse,
                args: to_strings(&[
                    "--provider",
                    "echo",
                    "--echo-delay-ms",
                    "500",
                    "--no-session-log",
                    "--yolo",
                    "hello from v0-02 echo probe",
                ]),
                env: vec![
                    ("HOME".into(), muse_home.to_string_lossy().to_string()),
                    (
                        "XDG_CONFIG_HOME".into(),
                        muse_home.join(".config").to_string_lossy().to_string(),
                    ),
                    (
                        "XDG_DATA_HOME".into(),
                        muse_home.join(".local/share").to_string_lossy().to_string(),
                    ),
                    ("MUSE_NO_AUTO_UPDATE".into(), "1".into()),
                ],
                auto_enter_on_trust_osc: false,
                auto_enter_at_ms: None,
                wait_secs: 10,
            },
            &scratch_work,
        )
        .await
        .unwrap();
        println!(
            "[muse-echo] queries(7501={}, da1={}, dsr={}) transitions={} bytes={}",
            res.osc7501_queries,
            res.da1_queries,
            res.dsr_queries,
            res.statuses.len(),
            res.byte_count
        );
        assert!(res.statuses.iter().any(|s| s.state == ProgramState::Working));
        assert!(res.statuses.iter().any(|s| s.state == ProgramState::Done));
    }
}

#[tokio::test]
#[ignore = "V0-02 real 1-turn live LLM check across all 6 harnesses (read-only logins, zero config writes)"]
async fn v0_02_live_real_turns_all_six() {
    let tmp = tempfile::tempdir().unwrap();
    let scratch_work = tmp.path().join("scratch_repo");
    std::fs::create_dir_all(&scratch_work).unwrap();
    let _ = cf_process::Program::new("git")
        .args(["init", "-q"])
        .cwd(&scratch_work)
        .output();

    let trusted_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .unwrap()
        .to_path_buf();
    let trusted_canon = std::fs::canonicalize(&trusted_dir).unwrap();
    let codex_trust = format!(
        "projects.\"{}\".trust_level=\"trusted\"",
        trusted_canon.to_string_lossy()
    );

    let specs: Vec<(LiveProbeSpec, &Path)> = vec![
        (
            LiveProbeSpec {
                label: "claude",
                program: which("claude").unwrap_or_default(),
                args: to_strings(&[
                    "--model",
                    "haiku",
                    "--permission-mode",
                    "bypassPermissions",
                    "Reply with ONLY OK and do not edit or run anything.",
                ]),
                env: vec![],
                auto_enter_on_trust_osc: false,
                auto_enter_at_ms: None,
                wait_secs: 20,
            },
            trusted_canon.as_path(),
        ),
        (
            LiveProbeSpec {
                label: "codex",
                program: which("codex").unwrap_or_default(),
                args: vec![
                    "--no-daemon".into(),
                    "--no-alt-screen".into(),
                    "-c".into(),
                    codex_trust,
                    "--dangerously-bypass-approvals-and-sandbox".into(),
                    "Reply with ONLY OK and do not edit or run anything.".into(),
                ],
                env: vec![],
                auto_enter_on_trust_osc: false,
                auto_enter_at_ms: Some(2000),
                wait_secs: 20,
            },
            trusted_canon.as_path(),
        ),
        (
            LiveProbeSpec {
                label: "pi",
                program: which("pi").unwrap_or_default(),
                args: to_strings(&[
                    "--no-session",
                    "--approve",
                    "Reply with ONLY OK and do not edit or run anything.",
                ]),
                env: vec![("PI_PROGRAM_STATUS".into(), "1".into())],
                auto_enter_on_trust_osc: false,
                auto_enter_at_ms: None,
                wait_secs: 18,
            },
            scratch_work.as_path(),
        ),
        (
            LiveProbeSpec {
                label: "devin",
                program: which("devin").unwrap_or_default(),
                args: to_strings(&[
                    "--process-model",
                    "in-process",
                    "--permission-mode",
                    "dangerous",
                    "--respect-workspace-trust",
                    "false",
                    "--",
                    "Reply with ONLY OK and do not edit or run anything.",
                ]),
                env: vec![],
                auto_enter_on_trust_osc: false,
                auto_enter_at_ms: None,
                wait_secs: 18,
            },
            scratch_work.as_path(),
        ),
        (
            LiveProbeSpec {
                label: "muse",
                program: which("muse").unwrap_or_default(),
                args: to_strings(&[
                    "--provider",
                    "echo",
                    "--echo-delay-ms",
                    "600",
                    "--no-session-log",
                    "--yolo",
                    "Reply with ONLY OK",
                ]),
                env: vec![("MUSE_NO_AUTO_UPDATE".into(), "1".into())],
                auto_enter_on_trust_osc: false,
                auto_enter_at_ms: None,
                wait_secs: 10,
            },
            scratch_work.as_path(),
        ),
        (
            LiveProbeSpec {
                label: "agy",
                program: which("agy").unwrap_or_default(),
                args: to_strings(&[
                    "--dangerously-skip-permissions",
                    "-i",
                    "Reply with ONLY OK",
                ]),
                env: vec![],
                auto_enter_on_trust_osc: true,
                auto_enter_at_ms: None,
                wait_secs: 20,
            },
            scratch_work.as_path(),
        ),
    ];

    for (spec, cwd) in specs {
        let label = spec.label;
        if spec.program.is_empty() {
            println!("[{label}] NOT INSTALLED");
            continue;
        }
        println!("=== LIVE V0-02: {label} ===");
        let res = run_live_probe(spec, cwd).await.unwrap();
        println!(
            "RESULT [{label}]: queries(7501={}, da1={}, dsr={}) | transitions={} | bytes={} | tail={:?}\n",
            res.osc7501_queries,
            res.da1_queries,
            res.dsr_queries,
            res.statuses.len(),
            res.byte_count,
            res.tail
        );
    }
}
