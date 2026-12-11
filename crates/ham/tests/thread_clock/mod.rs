//! The clock of a time bound: the wall clock less the time this thread waited for a processor, where the machine reports that wait
//! (Linux, the second number of `/proc/thread-self/schedstat`), and the wall clock elsewhere. The timed work is the work of one thread.
//! On a crowded build host the thread also waits for its turn on a processor, which says nothing about the work; everything else between
//! the two readings counts: the work, and a wait of its own (a sleep, a lock, a read that blocks).
#![allow(dead_code)]

use std::time::{Duration, Instant};

/// The time this thread has spent ready to run and waiting for a processor: the second number of `/proc/thread-self/schedstat`, in
/// nanoseconds (Linux). `None` where the machine has no such file.
pub fn thread_waited() -> Option<Duration> {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    let waited = text.split_whitespace().nth(1)?.parse().ok()?;
    Some(Duration::from_nanos(waited))
}

/// A reading of the clock: the wall clock and this thread's wait for a processor at its start.
pub struct ThreadClock {
    wall: Instant,
    waited: Option<Duration>,
}

impl ThreadClock {
    pub fn start() -> Self {
        // The wall clock first and the wait second here, the other way round in `elapsed`: a wait for a processor that falls between the
        // two readings is then counted, at either end.
        let wall = Instant::now();
        Self {
            wall,
            waited: thread_waited(),
        }
    }

    pub fn elapsed(&self) -> Duration {
        let waited = thread_waited();
        let wall = self.wall.elapsed();
        match (self.waited, waited) {
            (Some(start), Some(now)) => wall.saturating_sub(now.saturating_sub(start)),
            _ => wall,
        }
    }

    /// What the clock reads, for a failure message.
    pub fn what(&self) -> &'static str {
        if self.waited.is_some() {
            "the wall clock less this thread's wait for a processor"
        } else {
            "the wall clock"
        }
    }
}
