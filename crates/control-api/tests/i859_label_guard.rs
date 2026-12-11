//! Issue 859, point 4, the guard: a healthy read of the release label reports what it reported before the limit became a setting. It uses only
//! what the base had (`ReleaseLabel::new` and `ReleaseLabel::with_times`), so it runs green on the base too.
#![allow(clippy::unwrap_used)]

use control_api::version::{LabelParameters, LabelStore, ReleaseLabel, VERSION};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const TREE: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn newer_than_compiled() -> String {
    let (major, minor) = VERSION.split_once('.').unwrap();
    format!("{major}.{:02}", minor.parse::<u32>().unwrap() + 1)
}

/// A store that answers at once with a label of the live tree, and counts its reads.
struct Healthy {
    reads: AtomicUsize,
    version: String,
}

impl LabelStore for &Healthy {
    async fn read(&self) -> Result<LabelParameters, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(LabelParameters {
            label: Some(format!("{} {TREE}", self.version)),
            tree: Some(TREE.into()),
        })
    }
}

#[tokio::test]
async fn i859_guard_a_healthy_label_read_is_unchanged() {
    for version in [newer_than_compiled(), VERSION.to_string()] {
        let store = Healthy {
            reads: AtomicUsize::new(0),
            version: version.clone(),
        };
        // the constructor the Lambda uses, with no setting in the environment of the tests
        let label = ReleaseLabel::new(&store);
        assert_eq!(label.current().await, version);
        assert_eq!(label.current().await, version);
        assert_eq!(
            store.reads.load(Ordering::SeqCst),
            1,
            "a current label is kept for its interval"
        );
        // and the constructor with the four times
        let store = Healthy {
            reads: AtomicUsize::new(0),
            version: version.clone(),
        };
        let label = ReleaseLabel::with_times(
            &store,
            Duration::from_secs(30),
            Duration::from_secs(10),
            Duration::from_millis(500),
        );
        assert_eq!(label.current().await, version);
    }
}
