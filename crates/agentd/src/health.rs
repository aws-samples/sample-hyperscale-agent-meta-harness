//! `/ping` state: `HealthyBusy` while any turn runs, so AgentCore keeps the session.
//!
//! Issue 774: AgentCore Runtime V2 takes its snapshot of the machine at the first healthy `/ping`, so `/ping` answers healthy only once start-up has
//! finished ([`Health::starting`], [`Health::mark_ready`]; the server answers 503 before). The time of the last update is read from the clock when the
//! status last changed, and when it never changed it is read when `/ping` is asked: an instance restored from a snapshot never reports the snapshot's time.

use crate::time::now_unix;
use harness_protocol::runtime::{PingResponse, PingStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

#[derive(Debug)]
pub struct Health {
    busy: AtomicUsize,
    /// Unix seconds of the last status change; 0 until the first one.
    last_update: AtomicU64,
    /// Issue 774: start-up has finished, so `/ping` may report healthy.
    ready: AtomicBool,
}

impl Health {
    /// A health that is ready at once: what every caller but `agentd serve` builds (tests and tools that ping right away).
    pub fn new() -> Arc<Self> {
        let h = Self::starting();
        h.mark_ready();
        h
    }

    /// Issue 774: a health that is not ready: `/ping` is answered 503 until [`Health::mark_ready`] (`agentd serve` marks it once start-up has finished).
    pub fn starting() -> Arc<Self> {
        Arc::new(Self {
            busy: AtomicUsize::new(0),
            last_update: AtomicU64::new(0),
            ready: AtomicBool::new(false),
        })
    }

    /// Issue 774: start-up has finished; from now on `/ping` reports the status. The time of this change is not recorded: a snapshot may be taken
    /// right after it, and an instance restored from it would report that time.
    pub fn mark_ready(&self) {
        self.ready.store(true, Ordering::SeqCst);
    }

    /// Whether start-up has finished ([`Health::mark_ready`]).
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst) > 0
    }

    pub fn ping(&self) -> PingResponse {
        let last = self.last_update.load(Ordering::SeqCst);
        PingResponse {
            status: if self.is_busy() {
                PingStatus::HealthyBusy
            } else {
                PingStatus::Healthy
            },
            time_of_last_update: if last == 0 { now_unix() as u64 } else { last },
        }
    }

    /// Marks one turn running until the guard drops.
    pub fn busy(this: &Arc<Self>) -> BusyGuard {
        this.busy.fetch_add(1, Ordering::SeqCst);
        this.touch();
        BusyGuard(this.clone())
    }

    fn touch(&self) {
        self.last_update.store(now_unix() as u64, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub struct BusyGuard(Arc<Health>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
        self.0.touch();
    }
}
