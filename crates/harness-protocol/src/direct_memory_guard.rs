//! The settings of the worker's memory guard.
//!
//! In a session's machine the worker reads the available memory at a fixed interval. When less than a floor is left it ends the
//! command of the engine that holds the most memory, so that the session does not go silent. `StartDirectRunRequest.memoryGuard`
//! ([`MemoryGuardOptions`]) lets the user switch the guard off and set its floor and its interval. Every member is left out when the
//! user keeps the default, so a user who never touches the settings sends the request of an older client byte for byte.
//!
//! The numbers and what each rests on (the measurement of 2026-12-01 on a session machine of 8,016 MiB):
//!
//! - [`DEFAULT_MEMORY_GUARD_INTERVAL_MS`], 100: the interval at which the guard of the measurement acted; no other interval acted there.
//!   [`MIN_MEMORY_GUARD_INTERVAL_MS`] to [`MAX_MEMORY_GUARD_INTERVAL_MS`], 50 to 500: the intervals the measurement ran.
//! - [`DEFAULT_MEMORY_GUARD_FLOOR_MIB`], 1,024: the smallest floor the measurement ran that lies above 522 MiB, the largest average
//!   fall of one interval at the fastest measured fill (452 MiB) plus the lowest figure at which an end still saved the session
//!   (70 MiB). [`MIN_MEMORY_GUARD_FLOOR_MIB`] to [`MAX_MEMORY_GUARD_FLOOR_MIB`], 128 to 2,048: the floors the measurement ran.
//!
//! Everything here is re-exported from [`crate::direct`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The floor of available memory in MiB under which the guard ends a command, when the request names none.
pub const DEFAULT_MEMORY_GUARD_FLOOR_MIB: u32 = 1_024;
/// The lowest floor a request may name: the lowest floor the measurement ran.
pub const MIN_MEMORY_GUARD_FLOOR_MIB: u32 = 128;
/// The highest floor a request may name: the highest floor the measurement ran.
pub const MAX_MEMORY_GUARD_FLOOR_MIB: u32 = 2_048;
/// The milliseconds between two reads of the available memory, when the request names none.
pub const DEFAULT_MEMORY_GUARD_INTERVAL_MS: u32 = 100;
/// The shortest interval a request may name: the shortest interval the measurement ran.
pub const MIN_MEMORY_GUARD_INTERVAL_MS: u32 = 50;
/// The longest interval a request may name: the longest interval the measurement ran.
pub const MAX_MEMORY_GUARD_INTERVAL_MS: u32 = 500;

/// `StartDirectRunRequest.memoryGuard` (protocol 1.68.0): the user's settings of the worker's memory guard. The request type
/// refuses an unknown member before anything is stored; [`check_memory_guard`] is the one check of the two numbers, called by
/// `ham`, control-api (400 `invalid-memory-guard`) and the worker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryGuardOptions {
    /// `false` switches the guard off for the run: the worker reads no memory and ends no command. Absent and `true` leave it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The floor of available memory in MiB under which the guard ends a command: [`MIN_MEMORY_GUARD_FLOOR_MIB`] to
    /// [`MAX_MEMORY_GUARD_FLOOR_MIB`]. Absent means [`DEFAULT_MEMORY_GUARD_FLOOR_MIB`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_mib: Option<u32>,
    /// The milliseconds between two reads of the available memory: [`MIN_MEMORY_GUARD_INTERVAL_MS`] to
    /// [`MAX_MEMORY_GUARD_INTERVAL_MS`]. Absent means [`DEFAULT_MEMORY_GUARD_INTERVAL_MS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u32>,
}

impl MemoryGuardOptions {
    /// Whether the member says nothing, so that `ham` leaves it out of the request.
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.floor_mib.is_none() && self.interval_ms.is_none()
    }

    /// Whether the guard runs (on unless the member says `false`).
    pub fn enabled(&self) -> bool {
        self.enabled != Some(false)
    }

    /// The floor in MiB the guard uses.
    pub fn floor_mib(&self) -> u32 {
        self.floor_mib.unwrap_or(DEFAULT_MEMORY_GUARD_FLOOR_MIB)
    }

    /// The interval in milliseconds the guard uses.
    pub fn interval_ms(&self) -> u32 {
        self.interval_ms.unwrap_or(DEFAULT_MEMORY_GUARD_INTERVAL_MS)
    }
}

/// Why a `memoryGuard` member was refused: the number that is outside its bounds. The floor is reported first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryGuardProblem {
    FloorMib(u32),
    IntervalMs(u32),
}

impl std::fmt::Display for MemoryGuardProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MemoryGuardProblem::FloorMib(n) => write!(
                f,
                "memoryGuard.floorMib is {n} MiB; it must be {MIN_MEMORY_GUARD_FLOOR_MIB} to {MAX_MEMORY_GUARD_FLOOR_MIB} (leaving it out means {DEFAULT_MEMORY_GUARD_FLOOR_MIB})"
            ),
            MemoryGuardProblem::IntervalMs(n) => write!(
                f,
                "memoryGuard.intervalMs is {n} ms; it must be {MIN_MEMORY_GUARD_INTERVAL_MS} to {MAX_MEMORY_GUARD_INTERVAL_MS} (leaving it out means {DEFAULT_MEMORY_GUARD_INTERVAL_MS})"
            ),
        }
    }
}

/// The one check of a `memoryGuard` member: each number that is present lies within its bounds. A value outside them is refused,
/// never moved to the nearest bound. The numbers are checked also when `enabled` is `false`.
pub fn check_memory_guard(m: &MemoryGuardOptions) -> Result<(), MemoryGuardProblem> {
    if let Some(n) = m.floor_mib
        && !(MIN_MEMORY_GUARD_FLOOR_MIB..=MAX_MEMORY_GUARD_FLOOR_MIB).contains(&n)
    {
        return Err(MemoryGuardProblem::FloorMib(n));
    }
    if let Some(n) = m.interval_ms
        && !(MIN_MEMORY_GUARD_INTERVAL_MS..=MAX_MEMORY_GUARD_INTERVAL_MS).contains(&n)
    {
        return Err(MemoryGuardProblem::IntervalMs(n));
    }
    Ok(())
}
