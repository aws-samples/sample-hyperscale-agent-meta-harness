//! Issue 864, point R6: the four limits of the copies of the work are agentd settings with a range, as `AGENTD_DIRECT_UPLOAD_MAX_S` is.
//! `AGENTD_DIRECT_COPY_LATE_MS`, `AGENTD_DIRECT_COPY_GIT_LIMIT_MS`, `AGENTD_DIRECT_COPY_STORE_LIMIT_MS` and
//! `AGENTD_DIRECT_STOP_COPY_BUDGET_MS` are whole milliseconds: unset, empty, 0 or a value that is not a whole number keeps the constant
//! of `direct::snapshot` (the field is `None`); a whole number below 100 is 100, above 86,400,000 (one day, the most
//! `AGENTD_DIRECT_UPLOAD_MAX_S` gives one upload) is 86,400,000.
#![allow(clippy::unwrap_used)]

use agentd::config::DirectConfig;
use std::time::Duration;

const LATE: &str = "AGENTD_DIRECT_COPY_LATE_MS";
const GIT: &str = "AGENTD_DIRECT_COPY_GIT_LIMIT_MS";
const STORE: &str = "AGENTD_DIRECT_COPY_STORE_LIMIT_MS";
const STOP: &str = "AGENTD_DIRECT_STOP_COPY_BUDGET_MS";
const ALL: [&str; 4] = [LATE, GIT, STORE, STOP];

/// The four fields of the settings, in the order of [`ALL`].
fn limits(pairs: &[(&str, &str)]) -> [Option<Duration>; 4] {
    let d = DirectConfig::from_vars(&|k: &str| {
        pairs
            .iter()
            .find(|(name, _)| *name == k)
            .map(|(_, v)| (*v).to_string())
    });
    [
        d.copy_late,
        d.copy_git_limit,
        d.copy_store_limit,
        d.stop_copy_budget,
    ]
}

/// What one variable set to `value` gives its field, with the other three unset.
fn read(name: &str, value: &str) -> Option<Duration> {
    let i = ALL.iter().position(|n| *n == name).unwrap();
    let got = limits(&[(name, value)]);
    for (j, other) in got.iter().enumerate() {
        if j != i {
            assert_eq!(*other, None, "{name}={value:?} changed {}", ALL[j]);
        }
    }
    got[i]
}

#[test]
fn i864r6_each_copy_limit_is_clamped_into_its_range_and_a_bad_value_keeps_the_constant() {
    let floor = Duration::from_millis(100);
    let ceiling = Duration::from_millis(86_400_000);
    // The ceiling is the one `AGENTD_DIRECT_UPLOAD_MAX_S` allows one upload: storing a copy is an upload.
    assert_eq!(ceiling, agentd::http::UPLOAD_CEILING_MAX);
    assert_eq!(limits(&[]), [None; 4], "unset, as in the product");
    for name in ALL {
        for below in ["1", "50", "99"] {
            assert_eq!(
                read(name, below),
                Some(floor),
                "{name}={below}: below 100 ms is 100 ms"
            );
        }
        assert_eq!(read(name, "100"), Some(floor), "{name}=100");
        for kept in [400_u64, 120_000, 86_400_000] {
            assert_eq!(
                read(name, &kept.to_string()),
                Some(Duration::from_millis(kept)),
                "{name}={kept}: a value inside the range is kept"
            );
        }
        assert_eq!(read(name, " 2500 "), Some(Duration::from_millis(2_500)));
        for above in ["86400001", "999999999999", "18446744073709551615"] {
            assert_eq!(
                read(name, above),
                Some(ceiling),
                "{name}={above}: above 86,400,000 ms is 86,400,000 ms"
            );
        }
        // Zero and a value that is no whole number keep the constant: a limit of nothing would give every look up.
        for bad in ["", "0", "-1", "soon", "1.5"] {
            assert_eq!(read(name, bad), None, "{name}={bad:?}: keeps the constant");
        }
    }
}
