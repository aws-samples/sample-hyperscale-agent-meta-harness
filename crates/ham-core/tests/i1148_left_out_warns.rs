//! Issue 1148: the observation that the end commit left files out wears the screen's warning marker, as a red last log entry does.
#![allow(clippy::unwrap_used)]

use ham_core::state::Observation;

#[test]
fn i1148_files_left_out_wear_the_warning_marker() {
    let o = Observation {
        kind: "untracked_files_left_out".to_string(),
        text: "The harness did not commit 1 file.".to_string(),
    };
    assert!(o.warns());
    let red = Observation {
        kind: "last_log_entry_red".to_string(),
        text: "x".to_string(),
    };
    assert!(red.warns());
    let other = Observation {
        kind: "something_else".to_string(),
        text: "x".to_string(),
    };
    assert!(!other.warns());
}
