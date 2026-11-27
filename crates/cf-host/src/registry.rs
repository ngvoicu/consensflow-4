use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cf_panes::{PaneConfig, PaneError, PaneEvent, PaneHandle, PaneSnapshot, ReplayChunk};
use cf_proto::PaneSummary;
use tokio::sync::broadcast;

#[derive(Default)]
pub struct PaneRegistry {
    panes: Mutex<HashMap<String, Arc<PaneHandle>>>,
}

impl PaneRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn(&self, config: PaneConfig) -> Result<String, PaneError> {
        let pane = Arc::new(PaneHandle::spawn(config)?);
        let id = pane.pane_id().to_owned();
        if let Ok(mut guard) = self.panes.lock() {
            guard.insert(id.clone(), pane);
        }
        Ok(id)
    }

    pub fn get(&self, pane_id: &str) -> Option<Arc<PaneHandle>> {
        self.panes
            .lock()
            .ok()
            .and_then(|guard| guard.get(pane_id).cloned())
    }

    /// The program of every pane that runs: what an agent's own commands are started under.
    pub fn programs(&self) -> Vec<(u32, String)> {
        self.panes
            .lock()
            .ok()
            .map(|guard| {
                guard
                    .values()
                    .filter(|pane| pane.snapshot().alive)
                    .filter_map(|pane| pane.program())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn list(&self) -> Vec<PaneSummary> {
        let handles: Vec<Arc<PaneHandle>> = self
            .panes
            .lock()
            .ok()
            .map(|guard| guard.values().cloned().collect())
            .unwrap_or_default();
        handles.into_iter().map(|h| summary_of(h.snapshot())).collect()
    }

    pub fn attach(
        &self,
        pane_id: &str,
        since_seq: Option<u64>,
    ) -> Option<(PaneSummary, ReplayChunk, broadcast::Receiver<PaneEvent>)> {
        let pane = self.get(pane_id)?;
        pane.inc_attached();
        let rx = pane.subscribe();
        let replay = pane.replay_since(since_seq);
        let summary = summary_of(pane.snapshot());
        Some((summary, replay, rx))
    }

    pub fn detach(&self, pane_id: &str) {
        if let Some(pane) = self.get(pane_id) {
            pane.dec_attached();
        }
    }

    pub fn kill(&self, pane_id: &str) -> bool {
        let removed = self
            .panes
            .lock()
            .ok()
            .and_then(|mut guard| guard.remove(pane_id));
        if let Some(pane) = removed {
            pane.kill();
            true
        } else {
            false
        }
    }

    /// Closes a pane and comes back only when everything its program started is gone: for
    /// whoever is about to remove the folder those programs worked in.
    pub fn kill_and_wait(&self, pane_id: &str) -> bool {
        let removed = self
            .panes
            .lock()
            .ok()
            .and_then(|mut guard| guard.remove(pane_id));
        match removed {
            Some(pane) => {
                pane.kill();
                pane.wait_ended();
                true
            }
            None => false,
        }
    }

    pub fn kill_all(&self) {
        let all: Vec<Arc<PaneHandle>> = self
            .panes
            .lock()
            .ok()
            .map(|mut guard| guard.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for pane in &all {
            pane.kill();
        }
        // The host is about to end: nothing a pane started may outlive it.
        for pane in &all {
            pane.wait_ended();
        }
    }
}

pub fn summary_of(snap: PaneSnapshot) -> PaneSummary {
    PaneSummary {
        pane_id: snap.pane_id,
        alive: snap.alive,
        exit_code: snap.exit_code,
        cols: snap.cols,
        rows: snap.rows,
        seq: snap.seq,
        root_status: snap.root_status,
        sub_statuses: snap.sub_statuses,
    }
}
