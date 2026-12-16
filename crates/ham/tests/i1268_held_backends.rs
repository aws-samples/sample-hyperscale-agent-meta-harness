//! Issue 1268: with two backends a start that follows a run goes to the backend that holds that run. A held start (`--after <runId>`) is
//! aimed at the backend of the run it waits for, as `ham continue` is; a `--backend` that does not hold the run is refused before anything is
//! sent there, from a fresh process too (no run map in memory); a run that no backend holds starts nothing. A client with one backend sends
//! what it always sent. The compiled `ham` runs against two loopback stand-in stages (`stages`), with `work` as `default_backend`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use stages::{Spec, Stage, ham, home, one, serve, two};

/// The finished run on `spare`, the backend that is not the default.
const ON_SPARE: &str = "01M9H00000000000000000S001";
/// A run that neither backend holds.
const NOWHERE: &str = "01M9H00000000000000000X404";
const NEW_ON_WORK: &str = "01M9H00000000000000000W100";
const NEW_ON_SPARE: &str = "01M9H00000000000000000S100";

async fn world() -> (Stage, Stage, std::path::PathBuf) {
    let work = serve(Spec {
        runs: vec!["01M9H00000000000000000W001"],
        repos: vec![],
        started: NEW_ON_WORK,
    })
    .await;
    let spare = serve(Spec {
        runs: vec![ON_SPARE],
        repos: vec![],
        started: NEW_ON_SPARE,
    })
    .await;
    let h = home("i1268", &two(&work.endpoint, &spare.endpoint));
    (work, spare, h)
}

fn held(run: &str, extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = [
        "add a test",
        "--s3-only",
        "--direct",
        "--no-rules",
        "--after",
        run,
        "--no-follow",
        "--json",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    v.extend(extra.iter().map(ToString::to_string));
    v
}

fn follow_up(run: &str, extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = [
        "continue",
        run,
        "now the docs",
        "--no-follow",
        "--json",
        "--no-rules",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    v.extend(extra.iter().map(ToString::to_string));
    v
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_a_held_start_goes_to_the_backend_that_holds_the_run_it_waits_for() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &refs(&held(ON_SPARE, &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert!(r.out.contains(NEW_ON_SPARE), "{}{}", r.out, r.err);
    assert_eq!(spare.starts(), 1, "{:?}", spare.calls());
    assert_eq!(work.starts(), 0, "{:?}", work.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_a_held_start_after_a_run_no_backend_holds_starts_nothing_and_names_both() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &refs(&held(NOWHERE, &[]))).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(
        r.err
            .contains(&format!("run {NOWHERE}: not found on work, spare")),
        "{}",
        r.err
    );
    assert_eq!(work.starts() + spare.starts(), 0);
    // Issue 1367: the start line of --json is not printed; the error is one JSON object on standard output.
    let v: serde_json::Value =
        serde_json::from_str(r.out.trim()).unwrap_or_else(|_| panic!("{}", r.out));
    assert_eq!(r.out.lines().count(), 1, "{}", r.out);
    assert_eq!(v["error"]["code"], "error", "{}", r.out);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_the_check_of_a_held_start_asks_the_backend_of_the_run() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &refs(&held(ON_SPARE, &["--check"]))).await;
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!(spare.checks(), 1, "{:?}", spare.calls());
    assert_eq!(work.checks(), 0, "{:?}", work.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_a_held_start_named_on_a_backend_without_its_run_is_refused_from_a_fresh_process() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &refs(&held(ON_SPARE, &["--backend", "work"]))).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(
        r.err.contains(&format!(
            "run {ON_SPARE} is in backend spare; a held run starts where the run it waits for is, not on work. Leave out --backend, or name spare"
        )),
        "{}",
        r.err
    );
    assert_eq!(work.starts() + spare.starts(), 0, "{:?}", work.calls());
    // Issue 1367: the start line of --json is not printed; the error is one JSON object on standard output.
    let v: serde_json::Value =
        serde_json::from_str(r.out.trim()).unwrap_or_else(|_| panic!("{}", r.out));
    assert_eq!(r.out.lines().count(), 1, "{}", r.out);
    assert_eq!(v["error"]["code"], "error", "{}", r.out);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_a_follow_up_named_on_a_backend_without_its_run_is_refused_from_a_fresh_process() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &refs(&follow_up(ON_SPARE, &["--backend", "work"]))).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(
        r.err.contains(&format!(
            "run {ON_SPARE} is in backend spare; a follow-up starts where its run is, not on work. Leave out --backend, or name spare"
        )),
        "{}",
        r.err
    );
    assert!(!r.err.contains("--s3-only"), "{}", r.err);
    // `work` was asked once where the run is (the probe) and got nothing else for it: no read of its target and no start.
    assert_eq!(work.run_reads(ON_SPARE), 1, "{:?}", work.calls());
    assert_eq!(work.starts() + spare.starts(), 0, "{:?}", work.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_a_start_that_follows_a_run_named_on_its_own_backend_goes_there() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &refs(&follow_up(ON_SPARE, &["--backend", "spare"]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(spare.starts(), 1, "{:?}", spare.calls());
    let r = ham(&h, &refs(&held(ON_SPARE, &["--backend", "spare"]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(spare.starts(), 2, "{:?}", spare.calls());
    assert_eq!(work.starts(), 0, "{:?}", work.calls());
}

/// Guard, green on the base too: `ham continue <R>` with no --backend starts on R's backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_guard_a_follow_up_with_no_backend_named_starts_where_its_run_is() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &refs(&follow_up(ON_SPARE, &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(spare.starts(), 1, "{:?}", spare.calls());
    assert_eq!(work.starts(), 0, "{:?}", work.calls());
}

/// Guard, green on the base too: one backend sends one start and asks nothing first for --after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268_guard_one_backend_sends_one_start_and_no_probe_for_a_held_start() {
    let only = serve(Spec {
        runs: vec![ON_SPARE],
        repos: vec![],
        started: NEW_ON_SPARE,
    })
    .await;
    let h = home("i1268-one", &one(&only.endpoint));
    let r = ham(&h, &refs(&held(ON_SPARE, &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    // The start reads the stage's model list (no model is chosen here) and sends one start; no run is read first.
    assert_eq!(
        only.calls(),
        [
            "GET /direct/v1/direct/models",
            "POST /direct/v1/direct/runs"
        ]
    );
}

// ---- the set of backends, with stand-in planes --------------------------------------------------------------------------------------------

mod planes {
    use ham::backends::{Backends, BoxBuild, BuildFailure};
    use ham::http::{ControlPlane, Response, TransportError};
    use ham_core::backends::BackendDef;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<String>>>;

    /// A stand-in plane: holds `runs`, starts anything, logs `<alias> <METHOD> <path>`.
    struct Plane {
        alias: String,
        runs: Vec<&'static str>,
        log: Log,
    }

    impl ControlPlane for Plane {
        async fn call(
            &self,
            method: &str,
            path: &str,
            _headers: &[(String, String)],
            _body: Vec<u8>,
        ) -> Result<Response, TransportError> {
            self.log
                .lock()
                .unwrap()
                .push(format!("{} {method} {path}", self.alias));
            let mut headers = BTreeMap::new();
            headers.insert("x-hamh-backend-version".to_string(), "5.62".to_string());
            let (status, body) = match path.strip_prefix("/v1/runs/") {
                Some(id) if self.runs.contains(&id) => (200, serde_json::json!({"runId": id})),
                Some(_) => (
                    404,
                    serde_json::json!({"code": "not-found", "message": "no such run"}),
                ),
                None => (
                    200,
                    serde_json::json!({"runId": format!("NEW-{}", self.alias), "status": "active"}),
                ),
            };
            Ok(Response {
                status,
                headers,
                body: body.to_string().into_bytes(),
            })
        }

        async fn fetch(
            &self,
            _url: &str,
            _range: Option<(u64, u64)>,
            _if_match: Option<&str>,
        ) -> Result<Response, TransportError> {
            Ok(Response::default())
        }
    }

    async fn set(log: &Log) -> Backends<Plane> {
        let log = Arc::clone(log);
        let factory = move |d: BackendDef| -> BoxBuild<Plane> {
            let runs = if d.alias == "work" {
                vec!["W1"]
            } else {
                vec!["S1"]
            };
            let plane = Plane {
                alias: d.alias.clone(),
                runs,
                log: Arc::clone(&log),
            };
            Box::pin(async move { Ok::<_, BuildFailure>(plane) })
        };
        let def = |alias: &str| BackendDef {
            alias: alias.into(),
            api_endpoint: Some(format!("https://{alias}.example/direct")),
            region: None,
            aws_profile: None,
            customer_content: false,
        };
        Backends::connect(
            vec![def("work"), def("spare")],
            Some("work".into()),
            factory,
        )
        .await
        .unwrap()
    }

    fn posts(log: &Log) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .filter(|c| c.contains(" POST "))
            .cloned()
            .collect()
    }

    #[tokio::test]
    async fn i1268_a_start_body_with_after_run_and_no_target_goes_to_the_backend_of_that_run() {
        let log = Log::default();
        let b = set(&log).await;
        let body = serde_json::json!({"prompt": "x", "startWhen": {"afterRun": "S1"}}).to_string();
        let r = b
            .call("POST", "/v1/direct/runs", &[], body.into_bytes())
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(posts(&log), ["spare POST /v1/direct/runs"]);
        assert_eq!(b.backend_of("NEW-spare").as_deref(), Some("spare"));
    }

    #[tokio::test]
    async fn i1268_a_start_that_follows_two_runs_on_two_backends_is_refused_naming_both() {
        let log = Log::default();
        let b = set(&log).await;
        let body = serde_json::json!({"prompt": "x", "continueFrom": {"runId": "W1"},
            "startWhen": {"afterRun": "S1"}})
        .to_string();
        let e = b
            .call("POST", "/v1/direct/runs", &[], body.into_bytes())
            .await
            .err()
            .unwrap();
        match &e {
            TransportError::Local(l) => assert_eq!(
                l.to_string(),
                "this run continues run W1, which is in backend work, and waits for run S1, which is in backend spare; one run starts on one backend, so start it after a run of the same backend"
            ),
            other => panic!("{other:?}"),
        }
        assert!(posts(&log).is_empty(), "{:?}", log.lock().unwrap());
    }
}
