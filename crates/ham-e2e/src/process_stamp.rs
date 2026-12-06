//! The part of a scratch name that tells this process from an earlier one with the same id (issue 1022).
//!
//! A process id is new among the processes that run now, not over time: a build host hands an id out again within hours, nextest starts
//! one process for each test, and the runs of a host share one temp folder. A name of the process id alone can then be a folder that an
//! earlier process left, with that process's files in it. [`get`] is the id and the clock's time at the first call of this process: it is
//! the same for every call of one process, so a test that names its folder twice finds it again, and it differs for a later process with
//! the same id.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// `<process id>-<hex>`: the id of this process and the clock's nanoseconds at the first call of this process, modulo 2^32 (eight hex
/// digits at most, so a folder that holds a unix socket stays inside its path limit of 107 bytes).
pub fn get() -> String {
    static START: OnceLock<u128> = OnceLock::new();
    let nanos = *START.get_or_init(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    });
    format!("{}-{:x}", std::process::id(), nanos % (1 << 32))
}

#[cfg(test)]
mod tests {
    use super::get;

    #[test]
    fn the_stamp_is_the_process_id_and_a_time_and_stays_the_same_in_one_process() {
        let a = get();
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert_eq!(a, get(), "one process keeps one stamp");
        let (pid, time) = a.split_once('-').unwrap();
        assert_eq!(pid, std::process::id().to_string());
        assert!(
            !time.is_empty() && time.len() <= 8 && u64::from_str_radix(time, 16).is_ok(),
            "{a}"
        );
    }
}
