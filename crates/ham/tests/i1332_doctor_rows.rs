//! Issue 1332: `ham doctor` counts only the selectable rows of the engines a person can choose, and reads the newest smoke among them. Issue 524: Codex
//! is one of them, so its catalog line over the shipped catalog counts every row the stage serves, the two Codex rows included.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::doctor::{self, catalog_check};
use ham::http::{ControlPlane, Response, TransportError};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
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
    let codex = served.rows.iter().filter(|r| r.engine.as_str() == "codex");
    assert_eq!(codex.count(), 2);
    let kept: Vec<&str> = served.rows.iter().map(|r| r.smoked_at.as_str()).collect();
    let all = catalog_check(kept.len(), &kept, NOW_2100);

    let fake = Fake::start().await;
    let d = doctor::checks_at(&api(&fake), &fake.endpoint, "p", None, NOW_2100).await;
    let line = d.checks.iter().find(|c| c.name == "catalog").unwrap();
    assert_eq!(
        line.detail, all.detail,
        "the count and the newest smoke of every row"
    );
    assert_eq!((line.pass, line.warn), (all.pass, all.warn));
}

/// A stage whose list of models has one more row, of an engine this ham does not offer.
struct NewerStage(HttpsPlane);

impl ControlPlane for NewerStage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let mut r = self.0.call(method, path, headers, body).await?;
        if path == "/v1/models" {
            let mut list: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
            let rows = list["rows"].as_array_mut().unwrap();
            let mut row = rows[0].clone();
            row["engine"] = "pi".into();
            row["smokedAt"] = "2099-12-31T00:00:00Z".into();
            rows.push(row);
            r.body = serde_json::to_vec(&list).unwrap();
        }
        Ok(r)
    }

    async fn fetch(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        self.0.fetch(url, range, if_match).await
    }
}

#[tokio::test]
async fn i524_the_doctor_counts_no_row_of_an_engine_this_ham_does_not_offer() {
    let fake = Fake::start().await;
    let line = |d: doctor::Doctor| {
        let c = d.checks.into_iter().find(|c| c.name == "catalog").unwrap();
        c.detail
    };
    let plain = doctor::checks_at(&api(&fake), &fake.endpoint, "p", None, NOW_2100).await;
    let plane = HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap();
    let newer = Api::new(Arc::new(NewerStage(plane)));
    let newer = doctor::checks_at(&newer, &fake.endpoint, "p", None, NOW_2100).await;
    assert_eq!(line(newer), line(plain));
}
