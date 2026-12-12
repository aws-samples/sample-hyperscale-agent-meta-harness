//! Review of issue 1315: the tag explorer's remove-everywhere edit (`Effect::EditTags`, origin `Remove`) of a held run that no backend
//! holds. With several backends the plane answers 404 `not-found` with the words of `ham_core::backends::not_found_message`; the error of the
//! batch says the run was not found, as `ham tag` does (`api::run_on_no_backend`), and never that the stage needs a newer backend
//! (`api::TAGS_UNSUPPORTED`). Two stand-in stages in the process: each answers the list with no run and refuses the rest.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry, TAGS_UNSUPPORTED};
use ham::backends::{Backends, BoxBuild};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{Effect, Msg, TagsOrigin};
use ham_core::runtag::wire::{TagEdit, TagEditRequest};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const ID: &str = "01K6A0000000000000000000ZZ";

/// A stage that holds no run: the list is empty and every other call is a 404.
struct Empty;

impl ControlPlane for Empty {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let route = path.split('?').next().unwrap_or_default();
        let (status, body) = if method == "GET" && route == "/v1/runs" {
            (200, json!({ "runs": [] }))
        } else {
            (404, json!({"code": "not-found", "message": path}))
        };
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.66".to_string());
        Ok(Response {
            status,
            headers,
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("a tag edit fetches nothing")
    }
}

fn def(alias: &str) -> ham_core::backends::BackendDef {
    ham_core::backends::BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: Some(alias.into()),
        customer_content: false,
    }
}

#[tokio::test]
async fn i1315_the_explorer_s_removal_of_a_run_no_backend_holds_says_run_not_found() {
    let factory =
        |_d: ham_core::backends::BackendDef| -> BoxBuild<Empty> { Box::pin(async { Ok(Empty) }) };
    let plane = Backends::connect(vec![def("work"), def("spare")], None, factory)
        .await
        .unwrap();
    let api = Api::new(Arc::new(plane)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let batch = TagEditRequest {
        edits: vec![TagEdit {
            run_id: ID.into(),
            add: vec![],
            remove: vec!["topic:x".into()],
        }],
    };
    let msg = ham::tui::perform(
        &api,
        std::path::Path::new("."),
        Effect::EditTags {
            origin: TagsOrigin::Remove {
                tag: "topic:x".into(),
            },
            batches: vec![batch],
        },
    )
    .await;
    let Some(Msg::TagsEdited { results, .. }) = msg else {
        panic!("the edit answers TagsEdited: {msg:?}");
    };
    let [Err(error)] = results.as_slice() else {
        panic!("one failed batch: {results:?}");
    };
    assert_ne!(
        error, TAGS_UNSUPPORTED,
        "TRIGGER: a run no backend holds read as a stage that needs a newer backend"
    );
    assert!(error.starts_with("run not found: "), "{error}");
    assert!(
        error.contains(&format!("no run {ID} on any backend")),
        "the plane's words, which name the backends asked: {error}"
    );
    assert!(!error.contains("newer backend"), "{error}");
}
