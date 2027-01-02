//! Issue 1548: `ham watch <runId> --once --json` beside 250 active runs reads that one run and no list, and `ham` keeps to the wait a busy
//! stage names (`Retry-After`), each client at a moment of its own. The stage is the fake of `support` (the real control-api handler over an
//! in-memory store); nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild};
use ham::http::ControlPlane;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{WatchOptions, watch, watch_once};
use ham_core::backends::BackendDef;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{Fake, REGION, creds};
use tokio::task::JoinSet;

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

async fn start(fake: &Fake) -> String {
    let req =
        json!({"prompt": "Write one file", "target": {"mode": "s3-only"}, "model": support::MODEL});
    api(fake)
        .start_direct_run(&serde_json::from_value(req).unwrap(), "k-1548")
        .await
        .unwrap()
        .run_id
}

/// 249 more active runs of the user, each with its search item, all newer than `first`.
fn beside(fake: &Fake, first: &str) {
    let mut g = fake.mem.inner.lock().unwrap();
    let run = g.runs[first].clone();
    let ((owner, _), item) = g
        .index
        .iter()
        .next()
        .map(|(k, v)| (k.clone(), v.clone()))
        .unwrap();
    // One character that `first` does not have there, so no made-up id is the id of `first`.
    let other = if first.as_bytes()[22] == b'0' {
        '1'
    } else {
        '0'
    };
    for n in 1..250 {
        let id = format!("{}{other}{n:03}", &first[..22]);
        let (mut run, mut item) = (run.clone(), item.clone());
        run.run_id.clone_from(&id);
        item.run_id.clone_from(&id);
        g.index.insert(
            (owner.clone(), format!("SRCH#{}#{id}", item.created_at)),
            item,
        );
        g.runs.insert(id, run);
    }
}

/// The requests the stage received since `from`, as `<method> <path>`.
fn requests(fake: &Fake, from: usize) -> Vec<String> {
    fake.mem.seen()[from..]
        .iter()
        .map(|s| format!("{} {}", s.method, s.path))
        .collect()
}

#[tokio::test]
async fn i1548_one_read_of_one_of_250_active_runs_asks_for_no_list() {
    let fake = Fake::start().await;
    let run = start(&fake).await;
    beside(&fake, &run);
    assert_eq!(api(&fake).list_runs().await.unwrap().len(), 250);
    let from = fake.mem.seen().len();
    let mut out = Vec::new();
    watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let asked = requests(&fake, from);
    let of = |path: String| asked.iter().filter(|a| **a == path).count();
    assert_eq!(
        of("GET /v1/runs".into()),
        0,
        "{} requests, the last: {:?}",
        asked.len(),
        asked.last()
    );
    assert_eq!(of(format!("GET /v1/runs/{run}")), 1);
    assert_eq!(of(format!("GET /v1/runs/{run}/events")), 32);
    assert_eq!(of(format!("GET /v1/runs/{run}/messages")), 1);
    assert_eq!(asked.len(), 34);
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["run"]["nameSource"], "seed", "{v}");
}

#[tokio::test]
async fn i1548_a_busy_stage_is_asked_again_after_its_wait_and_each_client_at_its_own_moment() {
    let fake = Fake::start().await;
    let run = start(&fake).await;
    let from = fake.mem.seen().len();
    *fake.faults.v1_busy.lock().unwrap() = (run.clone(), 8, 1);
    let asks: Vec<_> = (0..8)
        .map(|_| {
            let (api, run) = (api(&fake), run.clone());
            tokio::spawn(async move { api.get_run(&run).await })
        })
        .collect();
    for a in asks {
        a.await.unwrap().unwrap();
    }
    let at: Vec<u128> = fake.mem.seen()[from..]
        .iter()
        .map(|s| s.at_ms.into())
        .collect();
    assert_eq!(
        at.len(),
        16,
        "one refused call and one that is answered for each client"
    );
    let (refused, again) = at.split_at(8);
    let waits: Vec<u128> = again.iter().map(|t| t - refused[0]).collect();
    assert!(
        waits.iter().all(|w| *w >= 1_000),
        "a client came back before the second the stage named: {waits:?}"
    );
    assert!(waits.iter().all(|w| *w < 10_000), "{waits:?}");
    assert!(
        waits[7] - waits[0] > 100,
        "the clients came back together: {waits:?}"
    );
}

#[tokio::test]
async fn i1548_a_watch_once_asks_again_for_the_event_shards_a_busy_stage_refused() {
    let fake = Fake::start().await;
    let run = start(&fake).await;
    *fake.faults.v1_busy.lock().unwrap() = ("/events".into(), 20, 1);
    let from = fake.mem.seen().len();
    let mut out = Vec::new();
    watch_once(&api(&fake), &run, true, &mut out)
        .await
        .unwrap_or_else(|e| panic!("the read gave up: {e:?}"));
    let events = format!("GET /v1/runs/{run}/events");
    let asked = requests(&fake, from)
        .iter()
        .filter(|a| **a == events)
        .count();
    assert_eq!(
        asked,
        32 + 20,
        "the 20 refused shards alone are asked again"
    );
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["run"]["status"], "active", "{v}");
}

/// The client of the stages `all`, by alias, as `ham` builds it: one plane for each stage behind the set of backends. Each call is tried once.
async fn client(all: &[(&'static str, &Fake)]) -> Api<Backends<HttpsPlane>> {
    let at: BTreeMap<String, String> = all
        .iter()
        .map(|(alias, f)| (alias.to_string(), f.endpoint.clone()))
        .collect();
    let defs = all.iter().map(|(alias, f)| BackendDef {
        alias: alias.to_string(),
        api_endpoint: Some(f.endpoint.clone()),
        region: None,
        aws_profile: None,
        customer_content: false,
    });
    let build = move |d: BackendDef| -> BoxBuild<HttpsPlane> {
        let plane = HttpsPlane::new(&at[&d.alias], Signer::new(REGION, creds())).unwrap();
        Box::pin(async move { Ok(plane) })
    };
    let set = Backends::connect(defs.collect(), None, build)
        .await
        .unwrap();
    Api::new(Arc::new(set)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(10),
    })
}

/// The wait belongs to the stage that named it: every later call to it starts after the wait, whether it names the backend or a run, and a
/// call to another stage does not wait.
#[tokio::test]
async fn i1548_a_wait_holds_back_every_call_to_its_stage_and_none_to_another() {
    let (work, spare) = (Fake::start().await, Fake::start().await);
    let (run, other) = (start(&work).await, start(&spare).await);
    for (several, wait) in [(false, 1), (true, 4)] {
        let api = if several {
            client(&[("work", &work), ("spare", &spare)]).await
        } else {
            client(&[("work", &work)]).await
        };
        // The client learns where the runs are.
        api.get_run(&run).await.unwrap();
        if several {
            api.get_run(&other).await.unwrap();
        }
        *work.faults.v1_busy.lock().unwrap() = (run.clone(), 1, wait);
        let refused = Instant::now();
        assert!(api.get_run(&run).await.is_err());
        if several {
            api.get_run(&other).await.unwrap();
            let took = refused.elapsed();
            assert!(
                took < Duration::from_secs(3),
                "the idle stage waited {took:?}"
            );
        }
        api.on("work").list_runs().await.unwrap();
        let took = refused.elapsed();
        assert!(
            took >= Duration::from_secs(wait.into()),
            "several {several}: the busy stage was asked after {took:?}"
        );
    }
}

/// The line of a followed watch promises no time that the wait of the stage may pass.
#[tokio::test]
async fn i1548_a_followed_watch_promises_no_earlier_read() {
    let fake = Fake::start().await;
    let run = start(&fake).await;
    fake.mem.complete_run(&run, false);
    *fake.faults.v1_busy.lock().unwrap() = ("/events".into(), 1, 1);
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: None,
    };
    let mut err = Vec::new();
    watch(&api(&fake), &run, &opts, &mut Vec::new(), &mut err)
        .await
        .unwrap();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("retrying in 0.04 s or later"), "{err}");
}

/// A stage on 127.0.0.1 that refuses `/first` at once and `/second` after half a second, each with its wait of `waits` in seconds, and answers
/// every other path 200. It notes when each request arrived, and for a refusal when it was sent.
async fn refusing(waits: [u64; 2]) -> (String, Arc<Mutex<Vec<(String, Instant)>>>) {
    let listener = support::reachable::reachable_tokio_listener();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<(String, Instant)>>> = Arc::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |uri: Uri| {
        let log = log.clone();
        async move {
            let wait = match uri.path() {
                "/first" => Some(waits[0]),
                "/second" => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Some(waits[1])
                }
                _ => None,
            };
            log.lock()
                .unwrap()
                .push((uri.path().to_string(), Instant::now()));
            match wait {
                Some(s) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [("retry-after", s.to_string())],
                )
                    .into_response(),
                None => StatusCode::OK.into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await });
    (base, seen)
}

/// When the stage saw `path`.
fn seen_at(seen: &Mutex<Vec<(String, Instant)>>, path: &str) -> Instant {
    let seen = seen.lock().unwrap();
    seen.iter().find(|(p, _)| p == path).unwrap().1
}

/// Two calls are under way when the stage refuses them one after the other. A call that already waits for the first refusal and a call made
/// after the second both keep to the later end of the two waits, whichever of them named it.
#[tokio::test]
async fn i1548_a_waiting_call_keeps_to_a_later_refusal_and_no_refusal_shortens_a_wait() {
    let early = |waits: [u64; 2]| async move {
        let (base, seen) = refusing(waits).await;
        let plane = HttpsPlane::new(&base, Signer::new(REGION, creds())).unwrap();
        let call = |path: &'static str| plane.call("GET", path, &[], Vec::new());
        let first_then_wait = async {
            assert_eq!(call("/first").await.unwrap().status, 503);
            call("/waiting").await.unwrap()
        };
        let second_then_later = async {
            assert_eq!(call("/second").await.unwrap().status, 503);
            call("/later").await.unwrap()
        };
        tokio::join!(first_then_wait, second_then_later);
        let end = (seen_at(&seen, "/first") + Duration::from_secs(waits[0]))
            .max(seen_at(&seen, "/second") + Duration::from_secs(waits[1]));
        ["/waiting", "/later"]
            .into_iter()
            .map(|p| (p, end.saturating_duration_since(seen_at(&seen, p))))
            .filter(|(_, early)| !early.is_zero())
            .map(|(p, early)| format!("waits {waits:?}: {p} came {early:?} too early"))
            .collect::<Vec<_>>()
    };
    let (rising, falling) = tokio::join!(early([1, 3]), early([3, 1]));
    let early = [rising, falling].concat();
    assert!(early.is_empty(), "{early:#?}");
}

/// One `ham watch --once` has many reads refused together. They wait for one moment that the client drew once, not for the latest of as many
/// draws, which would be close to the longest wait for every client and bring them all back together.
#[tokio::test]
async fn i1548_many_refused_reads_of_one_client_leave_the_clients_spread() {
    let (base, _) = refusing([1, 1]).await;
    let mut clients = JoinSet::new();
    for _ in 0..40 {
        let plane = Arc::new(HttpsPlane::new(&base, Signer::new(REGION, creds())).unwrap());
        clients.spawn(async move {
            let mut reads = JoinSet::new();
            for _ in 0..16 {
                let plane = plane.clone();
                reads.spawn(async move { plane.call("GET", "/second", &[], Vec::new()).await });
            }
            while let Some(read) = reads.join_next().await {
                assert_eq!(read.unwrap().unwrap().status, 503);
            }
            let refused = Instant::now();
            plane.call("GET", "/free", &[], Vec::new()).await.unwrap();
            refused.elapsed()
        });
    }
    let waits = clients.join_all().await;
    let soon = Duration::from_millis(1_500);
    assert!(
        waits.iter().any(|w| *w < soon),
        "no client came back in the first half of the time they are spread over: {waits:?}"
    );
}
