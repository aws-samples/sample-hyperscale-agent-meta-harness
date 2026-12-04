//! Issue 1135: the backend version a new run's Run item records is the version the stage reports at that moment: its release label when the
//! label is a version no older than the compiled one and names the source tree the stage runs, else the version compiled into control-api
//! (`version::reported_version`). The run start reads the label in the one call that reads the deployment.
#![allow(clippy::unwrap_used)]

use control_api::direct::backend_version_of;
use control_api::handler::DeployedAs;
use control_api::version::VERSION;

fn tree(c: char) -> String {
    std::iter::repeat_n(c, 64).collect()
}

fn deployed(label: Option<String>, live: Option<String>) -> DeployedAs {
    DeployedAs {
        digest: Some("d".repeat(64)),
        source_tree: live,
        label,
    }
}

#[test]
fn i1135_a_label_for_the_tree_the_stage_runs_is_the_version_the_run_records() {
    let label = format!("99.99 {}", tree('a'));
    assert_eq!(
        backend_version_of(&deployed(Some(label), Some(tree('a')))),
        "99.99"
    );
}

#[test]
fn i1135_without_a_usable_label_the_run_records_the_compiled_version() {
    let cases = [
        deployed(None, Some(tree('a'))),
        // A label of another source tree: an earlier deploy's.
        deployed(Some(format!("99.99 {}", tree('b'))), Some(tree('a'))),
        // A label older than the compiled version.
        deployed(Some(format!("0.01 {}", tree('a'))), Some(tree('a'))),
        // Not a label at all.
        deployed(Some("5.47".into()), Some(tree('a'))),
        deployed(None, None),
    ];
    for d in cases {
        assert_eq!(backend_version_of(&d), VERSION, "{d:?}");
    }
}
