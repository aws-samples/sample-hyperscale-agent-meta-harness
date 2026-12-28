//! The elapsed time, the token counts and the reconnect overlay of the run chat view. Pure: the app passes the clock in and draws
//! what comes back.
//!
//! * **Clock.** [`elapsed_s`] counts from the start of the run and stops at its end.
//! * **The link.** [`Link`] decides when a failing poll shows "connection lost, retrying": after a grace of [`GRACE_LATER_MS`] since the
//!   first failure, or [`GRACE_FIRST_MS`] while no read has ever succeeded. The first good read clears it, and the next failure starts a
//!   new grace, so a failure that ends inside the grace is never seen.

/// The grace before the overlay once a read has succeeded.
pub const GRACE_LATER_MS: u64 = 1_000;
/// The grace before the overlay while no read has succeeded yet.
pub const GRACE_FIRST_MS: u64 = 5_000;

/// Seconds from `started` to `ended` (or `now` while the run goes on, and never past `now`); never negative. `None` without a start.
pub fn elapsed_s(started: Option<i64>, ended: Option<i64>, now: i64) -> Option<u64> {
    let start = started?;
    let end = ended.map_or(now, |e| e.min(now));
    Some(span_s(start, end))
}

/// The seconds from `from` to `to`, never negative, and held at `u64::MAX` (the difference of two `i64` can need 65 bits).
fn span_s(from: i64, to: i64) -> u64 {
    let d = i128::from(to) - i128::from(from);
    u64::try_from(d.max(0)).unwrap_or(u64::MAX)
}

/// A token count in a few characters: `999`, `1.5k`, `113k`, `1.3M`.
pub fn tokens_text(n: u64) -> String {
    fn tenths(whole_tenths: u64, unit: &str) -> String {
        let (w, f) = (whole_tenths / 10, whole_tenths % 10);
        if f == 0 {
            format!("{w}{unit}")
        } else {
            format!("{w}.{f}{unit}")
        }
    }
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => tenths((n + 50) / 100, "k"),
        10_000..=999_499 => format!("{}k", (n + 500) / 1_000),
        999_500..=999_999 => "1M".to_string(),
        _ => {
            let t = (u128::from(n) + 50_000) / 100_000;
            tenths(u64::try_from(t).unwrap_or(u64::MAX), "M")
        }
    }
}

/// `5 s`, `1 min 12 s`, `2 h 5 min`.
fn duration_text(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => match s % 60 {
            0 => format!("{} min", s / 60),
            r => format!("{} min {r} s", s / 60),
        },
        _ => match (s % 3600) / 60 {
            0 => format!("{} h", s / 3600),
            m => format!("{} h {m} min", s / 3600),
        },
    }
}

/// How the link to the server looks at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// The last read worked, or nothing has failed yet.
    Connected,
    /// A read failed, inside the grace: nothing is shown.
    Quiet,
    /// A read has been failing for longer than the grace: the overlay shows.
    Lost { for_ms: u64, first_connect: bool },
}

/// The reconnect state machine, over a clock the caller passes in (milliseconds from any fixed start).
#[derive(Clone, Copy, Debug, Default)]
pub struct Link {
    /// A read has succeeded at least once.
    connected_once: bool,
    /// When the current run of failures began.
    failing_since: Option<u64>,
    last_ok: Option<u64>,
}

impl Link {
    pub fn new() -> Self {
        Self::default()
    }

    /// A read worked.
    pub fn on_ok(&mut self, now_ms: u64) {
        self.connected_once = true;
        self.failing_since = None;
        self.last_ok = Some(now_ms);
    }

    /// A read failed. Only the first failure of a run counts for the grace.
    pub fn on_err(&mut self, now_ms: u64) {
        self.failing_since.get_or_insert(now_ms);
    }

    pub fn state(&self, now_ms: u64) -> LinkState {
        let Some(since) = self.failing_since else {
            return LinkState::Connected;
        };
        let grace = if self.connected_once {
            GRACE_LATER_MS
        } else {
            GRACE_FIRST_MS
        };
        let for_ms = now_ms.saturating_sub(since);
        if for_ms >= grace {
            LinkState::Lost {
                for_ms,
                first_connect: !self.connected_once,
            }
        } else {
            LinkState::Quiet
        }
    }

    /// The overlay's words, once the grace is over.
    pub fn overlay(&self, now_ms: u64) -> Option<String> {
        match self.state(now_ms) {
            LinkState::Lost {
                for_ms,
                first_connect,
            } => {
                let what = if first_connect {
                    "Cannot connect yet, retrying"
                } else {
                    "Connection lost, retrying"
                };
                Some(format!("{what} ({})", duration_text(for_ms)))
            }
            _ => None,
        }
    }

    /// Seconds since the last good read; a failing poll does not reset it.
    pub fn age_s(&self, now_ms: u64) -> Option<u64> {
        self.last_ok.map(|t| now_ms.saturating_sub(t) / 1000)
    }
}
