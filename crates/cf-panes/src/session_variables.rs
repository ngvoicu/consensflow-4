//! The variables a harness's CLI sets to mark a session of its own, which every program it starts
//! inherits: who the session is, how to reach it, what it runs on. A ConsensFlow started from
//! inside such a session (an agent's shell, a test run, the app opened from one) would hand them
//! to every terminal: a Claude Code given `CLAUDE_CODE_CHILD_SESSION` saves no transcript, so its
//! conversation cannot be taken up again (seen in ConsensFlow 4 on 2026-12-02); one given the
//! parent's `CLAUDE_CODE_SESSION_ID` or `CODEX_THREAD_ID` is taken for it, and the messaging socket
//! and token reach into the parent. Configuration is no part of it (`CLAUDE_CONFIG_DIR`,
//! `CLAUDE_CODE_USE_BEDROCK`, `CODEX_HOME`, `PI_CODING_AGENT_DIR`) and goes through.
//!
//! ConsensFlow 3's list, as it read it from each harness's binary and held it live
//! (`cf-proto/src/agents.rs`, `Harness::session_variables`, T-971 and T-1024).
//!
//! The one list of them, for every harness: the adapters (`cf-harness`) keep none of their own,
//! and the host strips these from a model listing's and a login terminal's environment too.

use std::ffi::OsStr;

const SESSION_VARIABLES: &[&str] = &[
    // Claude Code
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "AI_AGENT",
    "TRACEPARENT",
    // Codex
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_TOOL_CALL_ID",
    "CODEX_CI",
    "CODEX_VERSION",
    "CODEX_NETWORK_PROXY_ACTIVE",
    "CODEX_PERMISSION_PROFILE",
    "CODEX_PLUGIN_METRICS_OUTPUT",
    // Pi
    "PI_CODING_AGENT",
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
    "PI_PROVIDER",
    "PI_MODEL",
    "PI_REASONING_LEVEL",
    // Devin
    "WINDSURF_CASCADE_TERMINAL",
    "DEVIN_DISABLE_HISTEXPAND",
    "DEVIN_TRACEPARENT",
    "CHISEL_SESSION_DB",
    // Its wire log: a member's Devin whose conversation the board keeps is given its own.
    "CHISEL_PURE_ACP_WIRE_LOG",
    // Muse Code
    "MUSE_SESSION_ID",
    "MUSE_THREAD_ID",
    "MUSE_CURRENT_SESSION_LOG",
    "MUSE_HUMAN_CONFIRMATION",
    "MUSE_RELEASE_INFO",
    "MUSE_TOOL_USE_ID",
    "CLAUDE_CODE_TOOL_USE_ID",
    "TRACESTATE",
    // agy
    "GEMINI_CLI",
    "ANTIGRAVITY_AGENT",
    "ANTIGRAVITY_CONVERSATION_ID",
    "ANTIGRAVITY_ROOT_CONVERSATION_ID",
    "ANTIGRAVITY_TRAJECTORY_ID",
    "ANTIGRAVITY_SOURCE_METADATA",
    "ANTIGRAVITY_AGENTAPI_EXE",
    // The language server of the agy session, and how to reach it.
    "ANTIGRAVITY_LS_ADDRESS",
    "ANTIGRAVITY_LS_VERSION",
    "ANTIGRAVITY_CSRF_TOKEN",
    "ANTIGRAVITY_PROJECT_ID",
    // Grok Build
    "GROK_AGENT",
    "GROK_AGENT_HOST_ALLOW_BACKGROUND_OPERATOR",
    "GROK_AGENT_HOST_BACKEND",
    "GROK_AGENT_HOST_GATEWAY_ROUTE",
    "GROK_AGENT_HOST_HEADLESS_RETRY_DEADLINE_SECS",
    "GROK_AGENT_HOST_INITIAL_MODEL",
    "GROK_AGENT_HOST_KILL_TASK",
    "GROK_AGENT_HOST_RUN_KIND",
    "GROK_AGENT_HOST_SYSTEM_CA",
    "GROK_DEFAULT_MODEL",
    "GROK_HOST_SERVER_HOOK_ENV",
    "GROK_HOST_SERVER_LAUNCHER_LOGIN",
    "GROK_HOST_SERVER_REMOTE_SETTINGS_FILE",
    "GROK_HOST_SERVER_REMOTE_SETTINGS_SNAPSHOT",
    "GROK_LEGACY_STORAGE_IMPORT",
    "GROK_PERMISSION_ASK_LOCAL_READS",
    "GROK_PERMISSION_CLIENT_IDENTIFIER",
    "GROK_PERMISSION_CLI_RULES",
    "GROK_PERMISSION_READ_ONLY_GROK_HOME",
    "GROK_PERMISSION_REMEMBER_APPROVALS",
    "GROK_PERMISSION_SANDBOX_LOCK",
    "GROK_PERMISSION_TEAM_LOCK",
    "GROK_PERMISSION_WORKTREE_APPROVALS",
    "GROK_PERMISSION_WRITE_AREA",
    "GROK_SANDBOX_HOST_SERVER_PROFILE",
    "GROK_SANDBOX_HOST_SERVER_ROOT",
    "GROK_SESSION_ID",
    "GROK_SESSION_IDLE_UNLOAD_DELAY_MS",
    "GROK_HOOK_EVENT",
    "GROK_HOOK_NAME",
    "GROK_PLUGIN_ROOT",
    "GROK_PLUGIN_DATA",
    "GROK_WORKSPACE_ROOT",
];

/// Whether `name` marks a session of some harness's own, as the system compares names: on
/// Windows in any case.
pub fn is_session_variable(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    SESSION_VARIABLES
        .iter()
        .any(|marked| if cfg!(windows) { marked.eq_ignore_ascii_case(name) } else { *marked == name })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_marked_and_a_setting_is_not() {
        for name in [
            "CLAUDECODE",
            "CLAUDE_CODE_CHILD_SESSION",
            "CODEX_THREAD_ID",
            "PI_SESSION_ID",
            "CHISEL_SESSION_DB",
            "CHISEL_PURE_ACP_WIRE_LOG",
            "GEMINI_CLI",
            "ANTIGRAVITY_AGENT",
            "ANTIGRAVITY_CONVERSATION_ID",
            "ANTIGRAVITY_ROOT_CONVERSATION_ID",
            "ANTIGRAVITY_TRAJECTORY_ID",
            "ANTIGRAVITY_SOURCE_METADATA",
            "ANTIGRAVITY_AGENTAPI_EXE",
            "ANTIGRAVITY_LS_ADDRESS",
            "ANTIGRAVITY_LS_VERSION",
            "ANTIGRAVITY_CSRF_TOKEN",
            "ANTIGRAVITY_PROJECT_ID",
            "CLAUDE_CODE_CHILD_NOTES_DIR",
            "GROK_AGENT",
            "GROK_AGENT_HOST_GATEWAY_ROUTE",
            "GROK_AGENT_HOST_INITIAL_MODEL",
            "GROK_DEFAULT_MODEL",
            "GROK_HOST_SERVER_HOOK_ENV",
            "GROK_LEGACY_STORAGE_IMPORT",
            "GROK_PERMISSION_READ_ONLY_GROK_HOME",
            "GROK_SANDBOX_HOST_SERVER_ROOT",
            "GROK_SESSION_ID",
            "GROK_SESSION_IDLE_UNLOAD_DELAY_MS",
            "GROK_HOOK_EVENT",
            "GROK_PLUGIN_ROOT",
            "GROK_WORKSPACE_ROOT",
        ] {
            assert!(is_session_variable(OsStr::new(name)), "{name}");
        }
        for name in [
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_USE_BEDROCK",
            "CODEX_HOME",
            "PI_CODING_AGENT_DIR",
            "ANTIGRAVITY_APP_DATA_DIR",
            "AGY_CLI_OSC7501_MESSAGES",
            "GROK_HOME",
            "GROK_CONFIG",
            "GROK_API_KEY",
            "ANTHROPIC_API_KEY",
            "PATH",
        ] {
            assert!(!is_session_variable(OsStr::new(name)), "{name}");
        }
        assert_eq!(is_session_variable(OsStr::new("claudecode")), cfg!(windows));
    }
}
