//! Content-free per-harness readiness probing and interactive login command lookup (`RM-08`).
//!
//! Strictly obeys Hard Rule #5: NEVER reads, copies, stores, or prints any API key, OAuth token,
//! cookie, or credential file content. Checks only binary presence, OS session context
//! (e.g. headless boot daemon / Session 0), and safe presence/status indicators.

use std::path::PathBuf;

use cf_base::env::Env;
use cf_proto::HarnessReadiness;

use crate::found::program as find_program;

/// Non-secret readiness probe result for one harness on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessProbe {
    pub installed: bool,
    pub version: Option<String>,
    pub readiness: HarnessReadiness,
    pub detail: Option<String>,
}

/// Interactive login program + arguments for a harness, launched inside a private ephemeral PTY
/// excluded from board history and logs (`RM-08`).
pub fn login_command_for(harness_id: &str) -> Option<(&'static str, &'static [&'static str])> {
    match harness_id {
        "claude" => Some(("claude", &["auth", "login"])),
        "codex" => Some(("codex", &["login"])),
        "pi" => Some(("pi", &["auth", "login"])),
        "devin" => Some(("devin", &["auth", "login"])),
        "muse" => Some(("muse", &["login"])),
        "agy" => Some(("agy", &[])),
        _ => None,
    }
}

/// Detects whether this host appears to be running in a headless boot context where OS
/// keychains or GUI login sessions are unavailable (e.g. Windows Session 0 or macOS LaunchDaemon
/// with no interactive Aqua session).
fn is_headless_boot_session(env: &Env) -> bool {
    if env.text("CF4_RUN_MODE") == Some("boot") {
        #[cfg(target_os = "macos")]
        {
            return env.text("DISPLAY").is_none() && env.text("TERM_PROGRAM").is_none();
        }
        #[cfg(windows)]
        {
            return env.text("SESSIONNAME").is_some_and(|s| s.eq_ignore_ascii_case("services"));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            return false;
        }
    }
    false
}

/// Checks whether a harness has standard non-secret login state files present on disk (checking
/// ONLY `Path::exists()` / file length > 0 — NEVER reading or opening any secret values!).
fn has_local_login_state(env: &Env, harness_id: &str) -> Option<bool> {
    let home = env.user_home()?;
    let candidates: &[PathBuf] = match harness_id {
        "claude" => &[home.join(".claude.json"), home.join(".claude").join(".credentials.json")],
        "codex" => &[home.join(".codex").join("auth.json"), home.join(".codex").join("config.toml")],
        "pi" => &[home.join(".pi").join("agent").join("auth.json"), home.join(".pi").join("agent").join("models.json")],
        "devin" => &[
            home.join(".config").join("devin").join("auth.json"),
            home.join(".config").join("devin").join("config.json"),
            home.join(".devin").join("auth.json"),
        ],
        "muse" => &[
            home.join(".config").join("muse").join("auth.json"),
            home.join(".config").join("muse").join("config.json"),
            home.join(".muse").join("auth.json"),
        ],
        "agy" => &[home.join(".gemini").join("antigravity-cli"), home.join(".gemini").join("oauth_creds.json")],
        _ => return None,
    };
    let present = candidates.iter().any(|p| p.exists());
    // Also honor standard API-key env var presence (checking ONLY `.is_some()`, never reading values).
    let env_present = match harness_id {
        "claude" => env.os("ANTHROPIC_API_KEY").is_some(),
        "codex" => env.os("OPENAI_API_KEY").is_some(),
        "agy" => env.os("GEMINI_API_KEY").is_some() || env.os("GOOGLE_API_KEY").is_some(),
        _ => false,
    };
    Some(present || env_present)
}

/// Fast, non-blocking, strictly content-free readiness probe for `BoardCall::Harnesses` (`RM-08`).
pub fn probe_harness(env: &Env, harness_id: &str, program: &str) -> HarnessProbe {
    let Some(_bin) = find_program(env, program) else {
        return HarnessProbe {
            installed: false,
            version: None,
            readiness: HarnessReadiness::Unknown,
            detail: Some("not installed".to_owned()),
        };
    };

    if is_headless_boot_session(env) {
        return HarnessProbe {
            installed: true,
            version: None,
            readiness: HarnessReadiness::NeedsLoggedInUser,
            detail: Some("running in unattended boot mode without an interactive user session".to_owned()),
        };
    }

    match has_local_login_state(env, harness_id) {
        Some(true) => HarnessProbe { installed: true, version: None, readiness: HarnessReadiness::Ready, detail: None },
        Some(false) => HarnessProbe {
            installed: true,
            version: None,
            readiness: HarnessReadiness::NeedsLogin,
            detail: Some("sign in on this host to use this harness".to_owned()),
        },
        None => HarnessProbe { installed: true, version: None, readiness: HarnessReadiness::Unknown, detail: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_commands_exist_for_all_six_harnesses_and_none_for_unknown() {
        for id in ["claude", "codex", "pi", "devin", "muse", "agy"] {
            assert!(login_command_for(id).is_some(), "missing login command for {id}");
        }
        assert!(login_command_for("unknown").is_none());
    }

    #[test]
    fn probe_reports_needs_login_and_ready_without_reading_file_contents() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let fake_codex = bin_dir.join(if cfg!(windows) { "codex.exe" } else { "codex" });
        std::fs::write(&fake_codex, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let env = Env::from_pairs([("PATH", bin_dir.into_os_string()), ("HOME", home.clone().into_os_string())]);
        let before = probe_harness(&env, "codex", "codex");
        assert!(before.installed);
        assert_eq!(before.readiness, HarnessReadiness::NeedsLogin);

        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex").join("auth.json"), "{}").unwrap();
        let after = probe_harness(&env, "codex", "codex");
        assert!(after.installed);
        assert_eq!(after.readiness, HarnessReadiness::Ready);
    }
}
