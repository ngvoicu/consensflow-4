use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use cf_base::time::{Clock, SystemClock};
use cf_proto::{DesktopLeaseHolder, DesktopLeaseSnapshot, DesktopLeaseWaiter};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

pub const DEFAULT_LEASE_TTL_MS: u64 = 60_000;

#[derive(Debug, Error)]
pub enum LeaseError {
    #[error("desktop lease was revoked by human stop")]
    Revoked,
    #[error("unknown lease id: {0}")]
    UnknownLease(String),
    #[error("desktop lease manager lock poisoned")]
    Poisoned,
}

struct ActiveLease {
    /// Private renewal/release grant — never placed inside public `DesktopLeaseHolder` snapshots.
    lease_id: String,
    holder: DesktopLeaseHolder,
    ttl_ms: u64,
}

struct QueuedRequest {
    waiter_id: u64,
    waiter: DesktopLeaseWaiter,
    ttl_ms: u64,
    tx: oneshot::Sender<Result<(String, DesktopLeaseSnapshot), LeaseError>>,
}

#[derive(Default)]
struct Inner {
    next_waiter_id: u64,
    active: Option<ActiveLease>,
    queue: VecDeque<QueuedRequest>,
}

pub struct DesktopLeaseManager {
    inner: Mutex<Inner>,
    events: broadcast::Sender<DesktopLeaseSnapshot>,
    clock: Arc<dyn Clock>,
}

impl Default for DesktopLeaseManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopLeaseManager {
    /// A lease manager on the system's clock.
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// A lease manager on a clock of the caller's: a test hands it one it moves by hand.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let (events, _) = broadcast::channel(64);
        Self { inner: Mutex::new(Inner::default()), events, clock }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DesktopLeaseSnapshot> {
        self.events.subscribe()
    }

    pub fn snapshot(&self) -> DesktopLeaseSnapshot {
        let Ok(mut guard) = self.inner.lock() else {
            return DesktopLeaseSnapshot::default();
        };
        let reaped = reap_expired(&mut guard, self.clock.now_ms());
        let snap = make_snapshot(&guard);
        if reaped {
            let _ = self.events.send(snap.clone());
        }
        snap
    }

    pub async fn acquire(
        &self,
        task_id: String,
        participant: String,
        ttl_ms: Option<u64>,
    ) -> Result<(String, DesktopLeaseSnapshot), LeaseError> {
        let ttl = ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS).clamp(100, 300_000);
        let (waiter_id, rx) = {
            let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
            let now = self.clock.now_ms();
            reap_expired(&mut guard, now);
            if guard.active.is_none() {
                let lease_id = Uuid::new_v4().to_string();
                guard.active = Some(ActiveLease {
                    lease_id: lease_id.clone(),
                    holder: DesktopLeaseHolder {
                        task_id,
                        participant,
                        acquired_at_ms: now,
                        expires_at_ms: now.saturating_add(ttl),
                    },
                    ttl_ms: ttl,
                });
                let snap = make_snapshot(&guard);
                let _ = self.events.send(snap.clone());
                return Ok((lease_id, snap));
            }
            guard.next_waiter_id = guard.next_waiter_id.wrapping_add(1);
            let waiter_id = guard.next_waiter_id;
            let (tx, rx) = oneshot::channel();
            guard.queue.push_back(QueuedRequest {
                waiter_id,
                waiter: DesktopLeaseWaiter { task_id, participant, queued_at_ms: now },
                ttl_ms: ttl,
                tx,
            });
            let snap = make_snapshot(&guard);
            let _ = self.events.send(snap);
            (waiter_id, rx)
        };

        // Ensures dropping/aborting a waiting acquire removes it from the queue (or releases a
        // lease promoted right at the drop boundary) so disconnected clients never lock out others.
        struct WaiterGuard<'a> {
            mgr: &'a DesktopLeaseManager,
            waiter_id: u64,
            rx: Option<oneshot::Receiver<Result<(String, DesktopLeaseSnapshot), LeaseError>>>,
        }
        impl Drop for WaiterGuard<'_> {
            fn drop(&mut self) {
                let Some(mut rx) = self.rx.take() else {
                    return;
                };
                if !self.mgr.cancel_waiter(self.waiter_id) {
                    if let Ok(Ok((lease_id, _))) = rx.try_recv() {
                        let _ = self.mgr.release(&lease_id);
                    }
                }
            }
        }

        let mut guard = WaiterGuard { mgr: self, waiter_id, rx: Some(rx) };
        let res = match guard.rx.as_mut() {
            Some(rx) => rx.await.map_err(|_| LeaseError::Revoked)?,
            None => Err(LeaseError::Revoked),
        };
        guard.rx = None;
        res
    }

    fn cancel_waiter(&self, waiter_id: u64) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if let Some(pos) = guard.queue.iter().position(|q| q.waiter_id == waiter_id) {
            guard.queue.remove(pos);
            let snap = make_snapshot(&guard);
            let _ = self.events.send(snap);
            true
        } else {
            false
        }
    }

    /// Extends the lease its holder still has, by `ttl_ms` or by the time it was granted for,
    /// counted from now. A lease that has expired or was revoked is not brought back: its id
    /// is unknown.
    pub fn renew(&self, lease_id: &str, ttl_ms: Option<u64>) -> Result<DesktopLeaseSnapshot, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        let now = self.clock.now_ms();
        let reaped = reap_expired(&mut guard, now);
        let renewed = match guard.active.as_mut() {
            Some(active) if active.lease_id == lease_id => {
                let ttl = ttl_ms.unwrap_or(active.ttl_ms).clamp(100, 300_000);
                active.ttl_ms = ttl;
                active.holder.expires_at_ms = now.saturating_add(ttl);
                true
            }
            _ => false,
        };
        if renewed || reaped {
            let _ = self.events.send(make_snapshot(&guard));
        }
        if renewed {
            Ok(make_snapshot(&guard))
        } else {
            Err(LeaseError::UnknownLease(lease_id.to_owned()))
        }
    }

    pub fn release(&self, lease_id: &str) -> Result<DesktopLeaseSnapshot, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        let now = self.clock.now_ms();
        let reaped = reap_expired(&mut guard, now);
        let matches = guard.active.as_ref().is_some_and(|a| a.lease_id == lease_id);
        if !matches {
            if reaped {
                let _ = self.events.send(make_snapshot(&guard));
            }
            return Err(LeaseError::UnknownLease(lease_id.to_owned()));
        }
        guard.active = None;
        promote_next(&mut guard, now);
        let snap = make_snapshot(&guard);
        let _ = self.events.send(snap.clone());
        Ok(snap)
    }

    pub fn force_stop(&self) -> DesktopLeaseSnapshot {
        let Ok(mut guard) = self.inner.lock() else {
            return DesktopLeaseSnapshot::default();
        };
        guard.active = None;
        while let Some(req) = guard.queue.pop_front() {
            let _ = req.tx.send(Err(LeaseError::Revoked));
        }
        let snap = make_snapshot(&guard);
        let _ = self.events.send(snap.clone());
        snap
    }

    pub fn expire_stale(&self) -> Option<DesktopLeaseSnapshot> {
        let Ok(mut guard) = self.inner.lock() else {
            return None;
        };
        if reap_expired(&mut guard, self.clock.now_ms()) {
            let snap = make_snapshot(&guard);
            let _ = self.events.send(snap.clone());
            Some(snap)
        } else {
            None
        }
    }
}

fn reap_expired(inner: &mut Inner, now: u64) -> bool {
    let expired = inner.active.as_ref().is_some_and(|a| now >= a.holder.expires_at_ms);
    if expired {
        inner.active = None;
        promote_next(inner, now);
        true
    } else {
        false
    }
}

fn promote_next(inner: &mut Inner, now: u64) {
    while let Some(next) = inner.queue.pop_front() {
        let lease_id = Uuid::new_v4().to_string();
        inner.active = Some(ActiveLease {
            lease_id: lease_id.clone(),
            holder: DesktopLeaseHolder {
                task_id: next.waiter.task_id,
                participant: next.waiter.participant,
                acquired_at_ms: now,
                expires_at_ms: now.saturating_add(next.ttl_ms),
            },
            ttl_ms: next.ttl_ms,
        });
        let snap = make_snapshot(inner);
        if next.tx.send(Ok((lease_id, snap))).is_ok() {
            return;
        }
        inner.active = None;
    }
}

fn make_snapshot(inner: &Inner) -> DesktopLeaseSnapshot {
    DesktopLeaseSnapshot {
        holder: inner.active.as_ref().map(|a| a.holder.clone()),
        queue: inner.queue.iter().map(|q| q.waiter.clone()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cf_base::time::ManualClock;

    use super::*;

    #[tokio::test]
    async fn fifo_queue_promotes_next_waiter_on_release() {
        let mgr = Arc::new(DesktopLeaseManager::new());
        let (lease1, snap1) = mgr.acquire("T-1".into(), "claude".into(), Some(10_000)).await.unwrap();
        assert_eq!(snap1.holder.as_ref().unwrap().task_id, "T-1");
        assert!(snap1.queue.is_empty());

        let mgr2 = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move { mgr2.acquire("T-2".into(), "codex".into(), Some(10_000)).await });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let mid = mgr.snapshot();
        assert_eq!(mid.holder.as_ref().unwrap().task_id, "T-1");
        assert_eq!(mid.queue.len(), 1);
        assert_eq!(mid.queue[0].task_id, "T-2");

        mgr.release(&lease1).unwrap();
        let (lease2, snap2) = waiter.await.unwrap().unwrap();
        assert_ne!(lease1, lease2);
        assert_eq!(snap2.holder.as_ref().unwrap().task_id, "T-2");
        assert!(snap2.queue.is_empty());
    }

    #[tokio::test]
    async fn force_stop_revokes_active_and_queued_waiters() {
        let mgr = Arc::new(DesktopLeaseManager::new());
        let (_lease1, _) = mgr.acquire("T-1".into(), "claude".into(), Some(10_000)).await.unwrap();

        let mgr2 = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move { mgr2.acquire("T-2".into(), "pi".into(), Some(10_000)).await });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let cleared = mgr.force_stop();
        assert!(cleared.holder.is_none());
        assert!(cleared.queue.is_empty());
        assert!(matches!(waiter.await.unwrap(), Err(LeaseError::Revoked)));
    }

    #[tokio::test]
    async fn renew_keeps_a_lease_past_its_first_expiry_and_an_unknown_id_is_refused() {
        let clock = Arc::new(ManualClock::at(1_000_000));
        let mgr = DesktopLeaseManager::with_clock(clock.clone());
        let (lease, granted) = mgr.acquire("T-1".into(), "claude".into(), Some(600)).await.unwrap();
        assert_eq!(granted.holder.unwrap().expires_at_ms, 1_000_600);

        clock.advance(400);
        let renewed = mgr.renew(&lease, None).unwrap();
        assert_eq!(renewed.holder.as_ref().unwrap().expires_at_ms, 1_001_000);

        // 800 ms after the grant: the first 600 ms have passed, the renewal holds it.
        clock.advance(400);
        assert_eq!(
            mgr.snapshot().holder.map(|h| h.task_id),
            Some("T-1".to_owned()),
            "a renewed lease must still be held after its first expiry"
        );
        assert!(matches!(mgr.renew("not-a-lease", None), Err(LeaseError::UnknownLease(_))));

        // Not renewed again: it runs out, and snapshot broadcasts the expiry.
        let mut events = mgr.subscribe();
        clock.advance(700);
        assert!(mgr.snapshot().holder.is_none());
        let ev = events.try_recv().unwrap();
        assert!(ev.holder.is_none());
        assert!(matches!(mgr.renew(&lease, None), Err(LeaseError::UnknownLease(_))));
    }

    #[tokio::test]
    async fn cancelling_a_queued_waiter_removes_it_and_never_locks_out_later_acquires() {
        let mgr = Arc::new(DesktopLeaseManager::new());
        let (lease1, _) = mgr.acquire("T-1".into(), "claude".into(), Some(10_000)).await.unwrap();

        let mgr2 = Arc::clone(&mgr);
        let ghost = tokio::spawn(async move { mgr2.acquire("T-ghost".into(), "codex".into(), Some(60_000)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(mgr.snapshot().queue.len(), 1);

        // Ghost client disconnects: aborting its acquire task removes it from queue immediately.
        ghost.abort();
        let _ = ghost.await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(mgr.snapshot().queue.is_empty(), "aborted waiter must be removed from queue");

        // Releasing T-1 leaves the lease free rather than promoting the dead waiter.
        let released = mgr.release(&lease1).unwrap();
        assert!(released.holder.is_none());
        let (_lease3, snap3) = mgr.acquire("T-3".into(), "pi".into(), Some(10_000)).await.unwrap();
        assert_eq!(snap3.holder.unwrap().task_id, "T-3");
    }
}
