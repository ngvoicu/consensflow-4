//! What Codex leaves on disk, and hands the hook of a prompt, as it takes the prompt up.

use std::path::Path;

/// Writes the rollout that shows `session` to be a root conversation in `project`, under `home`.
/// Gives the event `cf4 session-role` is then handed (`CID-06`).
pub fn prompt_taken_in(home: &Path, project: &Path, session: &str) -> String {
    let day = home.join(".codex/sessions/2026/12/15");
    std::fs::create_dir_all(&day).unwrap();
    let meta = serde_json::json!({
        "timestamp": "2026-12-15T10:00:00.000Z",
        "type": "session_meta",
        "payload": { "id": session, "cwd": project.to_string_lossy(), "source": "cli" },
    });
    std::fs::write(day.join(format!("rollout-2026-12-15T10-00-00-{session}.jsonl")), format!("{meta}\n")).unwrap();
    serde_json::json!({ "hook_event_name": "UserPromptSubmit", "session_id": session }).to_string()
}
