//! What Codex leaves on disk, and hands its turn-end hook, as a turn ends.

use std::path::Path;

/// Writes the rollout that shows `session` to be a root conversation in `project`, under `home`.
/// Gives the payload `cf4 session-role --notify` is then run with (`CID-06`).
pub fn turn_ended_in(home: &Path, project: &Path, session: &str) -> String {
    let day = home.join(".codex/sessions/2026/12/15");
    std::fs::create_dir_all(&day).unwrap();
    let meta = serde_json::json!({
        "timestamp": "2026-12-15T10:00:00.000Z",
        "type": "session_meta",
        "payload": { "id": session, "cwd": project.to_string_lossy(), "source": "cli" },
    });
    std::fs::write(day.join(format!("rollout-2026-12-15T10-00-00-{session}.jsonl")), format!("{meta}\n")).unwrap();
    serde_json::json!({ "type": "agent-turn-complete", "thread-id": session, "client": "codex-tui" }).to_string()
}
