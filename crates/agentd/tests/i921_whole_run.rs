//! The copy of the end in a whole run whose write of the git settings was refused: the real driver in process, the fake
//! engine, a fake AWS. No AWS call is made.
//!
//! At the first refused write of the git settings the end sequence stores the copy of the end as the tree is, before it waits. The
//! write then works, the harness commits, and the copy of the end is saved again with that commit. When that second copy is not
//! stored, the run is not told that the last copy could not be saved: the copy from before the wait holds the same files, and the
//! run is told that it lacks only the harness's commit.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::checked_write::{FileCalls, Host};
use agentd::direct::git_settings::{ANSWER_WITHIN, Repeat};
use direct_support::{Direct, FakeAws, Opts, RUN};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::direct::s3 as keys;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// The storage refuses the first write of the git settings at its sync, as it was seen to. From the second try on it takes every
/// write, and the bucket then fails every upload of a copy's bundle: the second copy of the end is not stored.
struct RefusedOnceThenNoCopies {
    files: AtomicU32,
    aws: FakeAws,
}

impl std::fmt::Debug for RefusedOnceThenNoCopies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefusedOnceThenNoCopies")
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

impl FileCalls for RefusedOnceThenNoCopies {
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<std::fs::File> {
        if self.files.fetch_add(1, Ordering::SeqCst) == 1 {
            // The copy of the end before the wait is stored by now.
            self.aws.fail_puts("snapshot.bundle", u32::MAX);
        }
        Host.create(path, mode)
    }

    fn sync(&self, file: &std::fs::File) -> std::io::Result<()> {
        if self.files.load(Ordering::SeqCst) == 1 {
            return Err(std::io::Error::from_raw_os_error(28));
        }
        file.sync_all()
    }
}

const SHORT: Repeat = Repeat {
    every: Duration::from_millis(200),
    for_at_most: Duration::from_secs(2),
    answer_within: ANSWER_WITHIN,
};

/// The copies of the session's end the bucket holds: every version of `snapshot.json` whose record says `final`.
fn copies_of_the_end(d: &Direct) -> usize {
    d.aws
        .versions_of(&keys::snapshot_json_key(RUN))
        .iter()
        .filter(|(_, record)| {
            serde_json::from_slice::<serde_json::Value>(record)
                .unwrap()
                .get("final")
                .is_some()
        })
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn i921_a_second_copy_of_the_end_that_fails_after_the_first_was_stored_says_what_the_first_holds()
 {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        ..Opts::default()
    })
    .await;
    let storage = Arc::new(RefusedOnceThenNoCopies {
        files: AtomicU32::new(0),
        aws: FakeAws {
            base: d.aws.base.clone(),
            state: d.aws.state.clone(),
        },
    });
    assert!(d.app.settings_write.set((storage.clone(), SHORT)).is_ok());
    let (_, _resp) = d.invoke().await;
    let s = d.summary();
    // The write worked at its second try: the run is the engine's and is delivered.
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{:?}",
        d.log.lines()
    );
    assert!(d.aws.get(&keys::bundle_key(RUN)).is_some());
    assert_eq!(
        copies_of_the_end(&d),
        1,
        "TRIGGER PRESENT is not shown: the copy of the end before the wait was not the one stored copy of the end; log: {:?}",
        d.log.lines()
    );
    let said: Vec<serde_json::Value> = d
        .aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == "copy_not_saved")
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0]["detail"],
        "The last copy of the work, with the harness's commit, could not be saved. The copy saved just before it holds the same files without that commit."
    );
}
