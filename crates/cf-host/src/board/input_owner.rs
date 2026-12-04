//! Single ordered input path per pane (`ARCH-04`).
//!
//! Human typing (`HostRequest::PaneInput`), automated delivery (`Step::TypeLine`, `Step::PressEnter`),
//! and pane resizes (`HostRequest::PaneResize`) must never race between writing to the PTY and
//! updating `Telling` / `UnsentInput` draft state. Each pane owns one mutex gate: callers acquire
//! that gate, perform the PTY I/O and state transition atomically, and only then release the gate.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Per-pane serialized input gate keyed by `pane_id`.
#[derive(Default)]
pub(super) struct PaneInputOwner {
    gates: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl PaneInputOwner {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Returns the per-pane serialization mutex, creating one on first use.
    pub(super) fn gate(&self, pane_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.gates.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(map.entry(pane_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))))
    }

    /// Removes a pane's gate once the pane has ended so the map stays bounded.
    pub(super) fn forget(&self, pane_id: &str) {
        let mut map = self.gates.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(pane_id);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier, Mutex};

    use cf_engine::{Step, Telling, Way};

    use super::PaneInputOwner;

    /// Decisive race test from `ARCH-04`: pauses a human PTY write right after the bytes hit the
    /// PTY and before `telling.keys()` runs, while scheduling an automated `Step::PressEnter`.
    /// Because both operations acquire the pane's `PaneInputOwner` gate, automated Enter waits
    /// until the human write + `telling.keys()` complete atomically, then sees the human's unsent
    /// draft and refuses to press Enter.
    #[test]
    fn human_write_and_automated_enter_serialize_so_draft_is_never_submitted() {
        let owner = Arc::new(PaneInputOwner::new());
        let pty_log: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
        // Bring telling into LineInPrompt where automated Enter is due right now.
        telling.status(0, Some(cf_proto::ProgramState::Idle));
        assert_eq!(telling.next(10, Some(1), false), Step::TypeLine { upto: 1 });
        telling.line_typed(10, 1);
        let telling = Arc::new(Mutex::new(telling));

        let hit_pty = Arc::new(Barrier::new(2));
        let release_human = Arc::new(Barrier::new(2));

        let human = {
            let owner = Arc::clone(&owner);
            let pty_log = Arc::clone(&pty_log);
            let telling = Arc::clone(&telling);
            let hit_pty = Arc::clone(&hit_pty);
            let release_human = Arc::clone(&release_human);
            std::thread::spawn(move || {
                let gate = owner.gate("pane-1");
                let _held = gate.lock().unwrap();
                // Step 1: human bytes hit the PTY.
                pty_log.lock().unwrap().push(b"draft".to_vec());
                hit_pty.wait();
                // Pause right at the old accounting boundary while delivery attempts PressEnter.
                release_human.wait();
                // Step 2: state accounting updates BEFORE releasing the pane gate.
                telling.lock().unwrap().keys(20, b"draft");
            })
        };

        // Wait until human bytes have written to PTY, then concurrently run automated delivery.
        hit_pty.wait();
        let auto = {
            let owner = Arc::clone(&owner);
            let pty_log = Arc::clone(&pty_log);
            let telling = Arc::clone(&telling);
            std::thread::spawn(move || {
                let gate = owner.gate("pane-1");
                let _held = gate.lock().unwrap();
                let mut t = telling.lock().unwrap();
                if matches!(t.next(25, Some(1), false), Step::PressEnter) {
                    pty_log.lock().unwrap().push(b"\r".to_vec());
                    t.enter_pressed(25);
                }
            })
        };

        // Give the automated thread a moment to block on the gate, then let the human finish.
        std::thread::sleep(std::time::Duration::from_millis(20));
        release_human.wait();
        human.join().unwrap();
        auto.join().unwrap();

        let written = pty_log.lock().unwrap();
        assert_eq!(*written, vec![b"draft".to_vec()], "automated Enter must never submit the human's draft");
    }
}
