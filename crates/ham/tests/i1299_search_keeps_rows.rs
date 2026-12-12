//! Issue 1299, in one process with one `Api`, as the message box of the terminal app runs commands: a `ham runs --q` read leaves the rows
//! a backend's last whole read left. When that backend fails later, `ham runs` still shows them from the earlier read, not only the
//! matches of the search. The stand-in stages filter with the service's own `RunFilter`.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::command::parse;
use ham_core::config::Config;
use ham_core::run_index::{RunFilter, RunRow, percent_decode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A stand-in stage: its run list under the query's filter, until `down` is set; then every call fails as a refused connection.
struct Stage {
    rows: Vec<Value>,
    down: Arc<AtomicBool>,
}

fn params(path: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some((_, q)) = path.split_once('?') {
        for kv in q.split('&').filter(|kv| !kv.is_empty()) {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            out.insert(k.to_string(), percent_decode(v).unwrap());
        }
    }
    out
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(TransportError::Network("connection refused".into()));
        }
        let (status, body) = if path.starts_with("/v1/runs") && !path.starts_with("/v1/runs/") {
            let filter = RunFilter::from_params(&params(path)).unwrap();
            let kept: Vec<&Value> = self
                .rows
                .iter()
                .filter(|r| {
                    filter.matches(&serde_json::from_value::<RunRow>((*r).clone()).unwrap())
                })
                .collect();
            (200, json!({ "runs": kept }))
        } else {
            (404, json!({"code": "not-found", "message": path}))
        };
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.65".to_string());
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
        unreachable!("ham runs fetches nothing")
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

fn row(id: &str, created: &str, title: &str) -> Value {
    json!({"runId": id, "status": "complete", "phase": "green", "target": {"mode": "s3-only"}, "createdAt": created,
        "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b", "title": title})
}

async fn runs<P: ControlPlane>(api: &Api<P>, args: &[&str]) -> (i32, String) {
    let mut argv = vec!["runs".to_string()];
    argv.extend(args.iter().map(ToString::to_string));
    let invocation = parse(&argv).unwrap();
    let env = |_: &str| None;
    let downloads = std::env::temp_dir();
    let out = run_captured(
        &invocation,
        &ExecContext {
            api,
            cfg: &Config::default(),
            downloads: &downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    (out.code, out.stdout_text())
}

#[tokio::test]
async fn i1299_a_search_leaves_the_rows_a_whole_read_kept_for_a_backend_that_fails_later() {
    let down = Arc::new(AtomicBool::new(false));
    let work_rows = vec![
        row(
            "01K6A0000000000000000000W2",
            "2026-12-10T10:00:09Z",
            "key-7f3a: the one",
        ),
        row(
            "01K6A0000000000000000000W1",
            "2026-12-09T10:00:09Z",
            "other work",
        ),
    ];
    let spare_rows = vec![row(
        "01K6A0000000000000000000S1",
        "2026-12-08T10:00:09Z",
        "spare work",
    )];
    let flag = Arc::clone(&down);
    let factory = move |d: ham_core::backends::BackendDef| -> BoxBuild<Stage> {
        let stage = if d.alias == "work" {
            Stage {
                rows: work_rows.clone(),
                down: Arc::clone(&flag),
            }
        } else {
            Stage {
                rows: spare_rows.clone(),
                down: Arc::new(AtomicBool::new(false)),
            }
        };
        Box::pin(async move { Ok(stage) })
    };
    let plane = Backends::connect(vec![def("work"), def("spare")], None, factory)
        .await
        .unwrap();
    let api = Api::new(Arc::new(plane)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let (code, whole) = runs(&api, &["--no-runway"]).await;
    assert_eq!(code, 0);
    assert_eq!(whole.lines().count(), 3, "{whole}");
    let (code, found) = runs(&api, &["--q", "key-7f3a"]).await;
    assert_eq!(code, 0);
    assert_eq!(found.lines().count(), 1, "{found}");
    down.store(true, Ordering::SeqCst);
    let (code, later) = runs(&api, &["--no-runway"]).await;
    assert_eq!(code, 0, "{later}");
    let ids: Vec<&str> = later
        .lines()
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "01K6A0000000000000000000W2",
            "01K6A0000000000000000000W1",
            "01K6A0000000000000000000S1"
        ],
        "the kept rows of work are those of its whole read, not the matches of the search: {later}"
    );
}
