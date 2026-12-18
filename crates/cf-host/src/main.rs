use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use base64::Engine as _;
use cf_base::env::Env;
use cf_host::machines::MachineRunMode;
use cf_host::{BoardConfig, HostServer};

/// Says why the host is not starting, and ends.
fn refuse(why: impl std::fmt::Display) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "cf-host: {why}");
    ExitCode::FAILURE
}

fn parse_mode(raw: Option<&str>) -> Result<MachineRunMode, String> {
    match raw.unwrap_or("user") {
        "user" => Ok(MachineRunMode::User),
        "boot" => Ok(MachineRunMode::Boot),
        other => Err(format!("invalid --mode {other:?} (expected 'user' or 'boot')")),
    }
}

/// Checks whether the current `PATH` looks like a minimal service-manager PATH (e.g. macOS
/// `launchd` or Linux `systemd --user`) that needs allowlisted login-shell PATH discovery (`RM-10`).
fn needs_login_env(env: &Env) -> bool {
    if cfg!(windows) || env.text("CF4_SKIP_LOGIN_ENV").is_some() || env.text("TERM").is_some() {
        return false;
    }
    let path = env.text("PATH").unwrap_or_default();
    let entries: Vec<&str> = path.split(':').filter(|s| !s.is_empty()).collect();
    entries.len() <= 4 && entries.iter().all(|p| matches!(*p, "/usr/bin" | "/bin" | "/usr/sbin" | "/sbin"))
}

fn merge_login_env(mut env: Env) -> Env {
    if !needs_login_env(&env) {
        return env;
    }
    let login = cf_host::login::environment(&env, Duration::from_secs(10));
    if !login.given.is_empty() {
        for (k, v) in login.given {
            env.set(k, v);
        }
    }
    env
}

fn run_service_cli(args: &[String], env: &Env) -> ExitCode {
    let Some(action) = args.first().map(String::as_str) else {
        return refuse(
            "usage: cf-host service install|uninstall|status [--mode user|boot] [--from <dir>] [--home <dir>]",
        );
    };
    let mut mode_str: Option<String> = None;
    let mut from_dir: Option<PathBuf> = None;
    let mut home_override: Option<PathBuf> = None;
    let mut register_os_service = true;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" => {
                i += 1;
                mode_str = args.get(i).cloned();
            }
            "--from" => {
                i += 1;
                from_dir = args.get(i).map(PathBuf::from);
            }
            "--home" => {
                i += 1;
                home_override = args.get(i).map(PathBuf::from);
            }
            "--no-register" => {
                register_os_service = false;
            }
            other => return refuse(format!("unknown option {other:?}")),
        }
        i += 1;
    }
    let mode = match parse_mode(mode_str.as_deref()) {
        Ok(m) => m,
        Err(why) => return refuse(why),
    };
    let Some(cf_home) = home_override.or_else(|| env.cf_home()) else {
        return refuse("no home folder is known (HOME or CONSENSFLOW4_HOME)");
    };
    match action {
        "install" => {
            let release_dir =
                from_dir.or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)));
            let Some(release_dir) = release_dir else {
                return refuse("could not determine release directory; pass --from <dir>");
            };
            match cf_host::service::install_service_with_options(&cf_home, &release_dir, mode, env, register_os_service)
            {
                Ok(status) => {
                    let _ =
                        writeln!(std::io::stdout(), "{}", serde_json::to_string_pretty(&status).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                Err(why) => refuse(why),
            }
        }
        "uninstall" => match cf_host::service::uninstall_service(&cf_home, mode, env) {
            Ok(()) => {
                let _ = writeln!(std::io::stdout(), "service uninstalled");
                ExitCode::SUCCESS
            }
            Err(why) => refuse(why),
        },
        "status" => {
            let status = cf_host::service::service_status(&cf_home, mode, env);
            let _ = writeln!(std::io::stdout(), "{}", serde_json::to_string_pretty(&status).unwrap_or_default());
            ExitCode::SUCCESS
        }
        other => refuse(format!("unknown service action {other:?} (expected install, uninstall, or status)")),
    }
}

fn run_release_cli(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let mut out_dir: Option<PathBuf> = None;
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--out" {
                    i += 1;
                    out_dir = args.get(i).map(PathBuf::from);
                }
                i += 1;
            }
            let Some(out_dir) = out_dir else {
                return refuse("usage: cf-host release keygen --out <dir>");
            };
            let (pkcs8, pubkey) = match cf_host::release::generate_ed25519_keypair() {
                Ok(pair) => pair,
                Err(why) => return refuse(why),
            };
            if let Err(why) = std::fs::create_dir_all(&out_dir) {
                return refuse(why);
            }
            let priv_path = out_dir.join("signing.pkcs8");
            let pub_path = out_dir.join("public.key");
            if let Err(why) = std::fs::write(&priv_path, &pkcs8) {
                return refuse(why);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&priv_path, std::fs::Permissions::from_mode(0o600));
            }
            let pub_b64 = base64::engine::general_purpose::STANDARD.encode(&pubkey);
            if let Err(why) = std::fs::write(&pub_path, format!("{pub_b64}\n")) {
                return refuse(why);
            }
            let _ = writeln!(std::io::stdout(), "wrote {} and {}", priv_path.display(), pub_path.display());
            ExitCode::SUCCESS
        }
        Some("sign") => {
            let mut manifest: Option<PathBuf> = None;
            let mut key: Option<PathBuf> = None;
            let mut out: Option<PathBuf> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--manifest" => {
                        i += 1;
                        manifest = args.get(i).map(PathBuf::from);
                    }
                    "--key" => {
                        i += 1;
                        key = args.get(i).map(PathBuf::from);
                    }
                    "--out" => {
                        i += 1;
                        out = args.get(i).map(PathBuf::from);
                    }
                    _ => {}
                }
                i += 1;
            }
            let (Some(manifest), Some(key), Some(out)) = (manifest, key, out) else {
                return refuse("usage: cf-host release sign --manifest <file> --key <pkcs8> --out <sig>");
            };
            let manifest_bytes = match std::fs::read(&manifest) {
                Ok(b) => b,
                Err(why) => return refuse(why),
            };
            let key_bytes = match std::fs::read(&key) {
                Ok(b) => b,
                Err(why) => return refuse(why),
            };
            let sig = match cf_host::release::sign_manifest_pkcs8(&manifest_bytes, &key_bytes) {
                Ok(s) => s,
                Err(why) => return refuse(why),
            };
            if let Err(why) = std::fs::write(&out, format!("{sig}\n")) {
                return refuse(why);
            }
            ExitCode::SUCCESS
        }
        Some(sub @ ("make-feed" | "verify-feed" | "check-mac-archive")) => {
            match cf_host::release_cli::run(sub, &args[1..]) {
                Ok(summary) => {
                    let _ = writeln!(std::io::stdout(), "{summary}");
                    ExitCode::SUCCESS
                }
                Err(why) => refuse(why),
            }
        }
        _ => refuse(cf_host::release_cli::RELEASE_USAGE),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    // The one read of the environment; everything below is handed what it needs.
    let env = Env::from_process();

    // Service management, staged activation, and release signing subcommands (`RM-09`/`RM-10`).
    match raw_args.first().map(String::as_str) {
        Some("service") => return run_service_cli(&raw_args[1..], &env),
        Some("release") => return run_release_cli(&raw_args[1..]),
        Some("stage-activate") => {
            let mut from_dir: Option<PathBuf> = None;
            let mut home_override: Option<PathBuf> = None;
            let mut expect_version: Option<String> = None;
            let mut timeout_secs: u64 = 5;
            let mut i = 1;
            while i < raw_args.len() {
                match raw_args[i].as_str() {
                    "--from" => {
                        i += 1;
                        from_dir = raw_args.get(i).map(PathBuf::from);
                    }
                    "--home" => {
                        i += 1;
                        home_override = raw_args.get(i).map(PathBuf::from);
                    }
                    "--expect-version" => {
                        i += 1;
                        let Some(val) = raw_args.get(i).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                            return refuse("missing value for --expect-version");
                        };
                        expect_version = Some(val.to_owned());
                    }
                    "--timeout-secs" => {
                        i += 1;
                        if let Some(s) = raw_args.get(i) {
                            if let Ok(v) = s.parse::<u64>() {
                                timeout_secs = v.max(1);
                            }
                        }
                    }
                    other => return refuse(format!("unknown option {other:?}")),
                }
                i += 1;
            }
            let Some(from_dir) = from_dir else {
                return refuse(
                    "usage: cf-host stage-activate --from <dir> [--home <dir>] [--timeout-secs 5] [--expect-version <version>]",
                );
            };
            let Some(cf_home) = home_override.or_else(|| env.cf_home()) else {
                return refuse("no home folder is known (HOME or CONSENSFLOW4_HOME)");
            };
            let expected_version = expect_version.as_deref().unwrap_or(env!("CARGO_PKG_VERSION"));
            return match cf_host::service::stage_activate(
                &cf_home,
                &from_dir,
                expected_version,
                Duration::from_secs(timeout_secs),
            )
            .await
            {
                Ok(outcome) => {
                    let _ = writeln!(
                        std::io::stdout(),
                        "activated {} (boot_id={}, version={})",
                        outcome.active_release.display(),
                        outcome.boot_id,
                        outcome.host_version
                    );
                    ExitCode::SUCCESS
                }
                Err(why) => refuse(why),
            };
        }
        _ => {}
    }

    // Self-sufficient login-shell PATH when launched under launchd or systemd --user (`RM-10`).
    let mut env = merge_login_env(env);

    // On Windows, which ConPTY its terminals use: Windows' own drops the answer to the status
    // question of Claude Code, Muse Code and agy (`cf_panes::conpty`).
    if let Some(line) = cf_panes::conpty::said() {
        let _ = writeln!(std::io::stderr(), "cf-host: {line}");
    }

    let mut args = raw_args.into_iter();
    let mut socket_path: Option<PathBuf> = None;
    let mut home_override: Option<PathBuf> = None;
    let mut cf4: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket_path = args.next().map(PathBuf::from),
            "--home" => home_override = args.next().map(PathBuf::from),
            "--cf4" => cf4 = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    // No folder is made up: without a known home, the host does not start.
    let Some(home) = home_override.or_else(|| env.cf_home()) else {
        return refuse("no home folder is known (HOME or CONSENSFLOW4_HOME)");
    };
    env.set("CONSENSFLOW4_HOME", home.to_string_lossy().into_owned());
    let _ = cf_host::log::init(&home, env.text("CF4_LOG"));
    let incarnation = uuid::Uuid::new_v4();
    let path = socket_path.unwrap_or_else(|| home.join("host.sock"));
    tracing::info!(
        %incarnation,
        version = env!("CARGO_PKG_VERSION"),
        pid = std::process::id(),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        socket = %path.display(),
        "cf-host starting"
    );
    // The `cf4` command the agents run sits beside this program unless another is named.
    let Some(cf4) = cf4.or_else(|| {
        let beside = std::env::current_exe().ok()?.parent()?.join(format!("cf4{}", std::env::consts::EXE_SUFFIX));
        beside.is_file().then_some(beside)
    }) else {
        return refuse("the cf4 command is not beside this program; name it with --cf4 <path>");
    };

    let server = HostServer::new(path).with_board(BoardConfig {
        ledger_path: home.join("board.sqlite3"),
        launches_root: home.join("launches"),
        cf4,
        env,
        harnesses: cf_harness::all(),
        // What a team member's earlier terminal left running, after a host was killed or
        // the harness ended by itself, is ended at its next start if it was written down
        // while that terminal lived, and the agent is told so with its first read (the
        // owner's yes of 2026-11-30): `see_to_what_was_left`.
        leftovers: cf_host::Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    });
    // Asked to end (Ctrl-C, or a polite signal), the host closes every pane, and everything
    // the panes' programs started, before it goes.
    let stop = server.shutdown_handle();
    tokio::spawn(async move {
        let interrupted = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            if let Ok(mut asked) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = interrupted => {}
                    _ = asked.recv() => {}
                }
                let _ = stop.send(true);
                return;
            }
        }
        let _ = interrupted.await;
        let _ = stop.send(true);
    });
    match server.run().await {
        Ok(()) => {
            tracing::info!(%incarnation, "cf-host stopped cleanly");
            ExitCode::SUCCESS
        }
        Err(why) => {
            tracing::error!(%incarnation, error = %why, "cf-host exited with error");
            refuse(why)
        }
    }
}
