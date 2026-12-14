//! Issue 1332: the stage's catalog holds the two Codex rows while this ham refuses Codex (`engines::available()` does not list it, the engine is on its
//! way: "not available yet"). `ham doctor` counts only the selectable rows of the engines a person can choose, and reads the newest smoke among them:
//! its catalog line over the shipped catalog is the line of the same catalog without the rows of an engine `available()` does not list. Which model
//! a run uses does not change.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::doctor::{self, catalog_check};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham_core::engines;
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

/// 2100-01-01T00:00:00Z: every record is old, so the line depends only on the rows.
const NOW_2100: u64 = 4_102_444_800;

fn api(fake: &Fake) -> Api<HttpsPlane> {
    let plane = HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap();
    Api::new(Arc::new(plane)).with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(10),
    })
}

#[tokio::test]
async fn i1332_the_doctor_counts_the_rows_of_the_engines_a_person_can_choose() {
    let served = control_api::direct_models::models_response();
    let offered = |id: &str| engines::available().iter().any(|e| e.id == id);
    assert!(
        served.rows.iter().any(|r| !offered(r.engine.as_str())),
        "the shipped catalog holds rows of an engine this ham does not offer (the Codex rows of issue 1332)"
    );
    let kept: Vec<&str> = served
        .rows
        .iter()
        .filter(|r| offered(r.engine.as_str()))
        .map(|r| r.smoked_at.as_str())
        .collect();
    let without = catalog_check(kept.len(), &kept, NOW_2100);

    let fake = Fake::start().await;
    let d = doctor::checks_at(&api(&fake), &fake.endpoint, "p", None, NOW_2100).await;
    let line = d.checks.iter().find(|c| c.name == "catalog").unwrap();
    assert_eq!(
        line.detail, without.detail,
        "the count and the newest smoke of the catalog without the rows of an engine that is not available"
    );
    assert_eq!((line.pass, line.warn), (without.pass, without.warn));
}
