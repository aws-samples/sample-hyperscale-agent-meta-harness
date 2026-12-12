//! Issue 1316: `ham --backend <alias> runs` shows the runway of that backend alone, in JSON and text, and that runway is the one the merged
//! list `ham runs` gives the same backend: the same `basis`, `basisRuns`, `basisSeconds`, `runs` and `hours`. A backend whose list holds
//! delivered runs is never counted at the limit of a run with `basisRuns` 0; a backend with no run at all still is. The compiled `ham` runs
//! against two loopback stand-in stages, `pilot` and `spare`, each with delivered runs and one working run, and against one stage reached
//! under two aliases ([`crate::stages`] gives the home folder and the process); nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

use crate::stages::{Ran, ham, home};
use harness_protocol::common::rfc3339_of_unix;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const H: i64 = 3_600;
const OWNER: &str = "arn:aws:sts::1:assumed-role/A/b";

/// A stand-in stage on 127.0.0.1 that answers `GET <prefix>/v1/runs` with `rows` (one page) and every other route 404, with the backend
/// version header a stage sends.
async fn serve(rows: Vec<Value>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let rows = rows.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default().to_string();
                let route = words
                    .next()
                    .unwrap_or_default()
                    .split('?')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let (status, reply) = if method == "GET" && route.ends_with("/v1/runs") {
                    ("200 OK", json!({ "runs": rows }))
                } else {
                    (
                        "404 Not Found",
                        json!({"code": "not-found", "message": "no such route"}),
                    )
                };
                let text = reply.to_string();
                let out = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: 5.65\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/direct")
}

/// The config of the backends `(alias, address)`, in that order, as `[[backend]]` tables.
fn tables(backends: &[(&str, &str)]) -> String {
    let mut c = String::from("region = \"us-east-1\"\nconfigVersion = 1\n");
    for (alias, endpoint) in backends {
        c.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\n"
        ));
    }
    c
}

fn said(r: &Ran) -> String {
    format!("exit {}\nstdout:\n{}\nstderr:\n{}", r.code, r.out, r.err)
}

fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

fn row(id: &str, status: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-01T10:00:09Z", "ownerPrincipalArn": OWNER});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

/// A delivered run that took `secs` and ended `ago` seconds before `now`.
fn delivered(id: &str, now: i64, ago: i64, secs: i64) -> Value {
    row(
        id,
        "complete",
        json!({"createdAt": rfc3339_of_unix(now - ago - secs), "lastActivity": rfc3339_of_unix(now - ago)}),
    )
}

/// `pilot`: three delivered runs of 3 h each and one run that started an hour ago, expected to end at `now + 2 h`, the middle of a tenth of
/// an hour, so the hours two reads show agree while the clock moves on between them.
fn pilot_rows(now: i64) -> Vec<Value> {
    vec![
        row(
            "01M9P000000000000000000PW1",
            "active",
            json!({"createdAt": rfc3339_of_unix(now - H)}),
        ),
        delivered("01M9P000000000000000000PD1", now, 10 * H, 3 * H),
        delivered("01M9P000000000000000000PD2", now, 20 * H, 3 * H),
        delivered("01M9P000000000000000000PD3", now, 30 * H, 3 * H),
    ]
}

/// `spare`: four delivered runs of 1, 2, 3 and 4 h (a median of 2.5 h) and one run that started 1.5 h ago: an expected end at `now + 1 h`.
fn spare_rows(now: i64) -> Vec<Value> {
    vec![
        row(
            "01M9S000000000000000000SW1",
            "active",
            json!({"createdAt": rfc3339_of_unix(now - 3 * H / 2)}),
        ),
        delivered("01M9S000000000000000000SD1", now, 12 * H, H),
        delivered("01M9S000000000000000000SD2", now, 22 * H, 2 * H),
        delivered("01M9S000000000000000000SD3", now, 32 * H, 3 * H),
        delivered("01M9S000000000000000000SD4", now, 42 * H, 4 * H),
    ]
}

/// A home folder whose config names the stand-ins `pilot` and `spare`, in that order.
async fn two_stages(label: &str) -> PathBuf {
    let t = now();
    let pilot = serve(pilot_rows(t)).await;
    let spare = serve(spare_rows(t)).await;
    home(
        &format!("i1316-{label}"),
        &tables(&[("pilot", &pilot), ("spare", &spare)]),
    )
}

fn json_of(r: &Ran) -> Value {
    assert_eq!(r.code, 0, "{}", said(r));
    serde_json::from_str(r.out.trim()).unwrap_or_else(|e| panic!("{e}: {}", said(r)))
}

/// The entry of `runways` whose `backend` is `alias`.
fn entry<'a>(v: &'a Value, alias: &str) -> &'a Value {
    v["runways"]
        .as_array()
        .unwrap_or_else(|| panic!("no runways list: {v}"))
        .iter()
        .find(|x| x["backend"] == alias)
        .unwrap_or_else(|| panic!("no runway of {alias}: {v}"))
}

/// The members issue 1316 found different between a scoped list and the merged list.
fn judged(x: &Value) -> Value {
    json!({"basis": x["basis"], "basisRuns": x["basisRuns"], "basisSeconds": x["basisSeconds"],
        "runs": x["runs"], "hours": x["hours"]})
}

/// The runway lines and asks on standard error.
fn runway_lines(r: &Ran) -> Vec<String> {
    r.err
        .lines()
        .filter(|l| l.starts_with("runway"))
        .map(str::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1316_a_scoped_json_list_has_the_runway_of_its_backend_only() {
    let h = two_stages("scoped-json").await;
    for (alias, other) in [("pilot", "spare"), ("spare", "pilot")] {
        let v = json_of(&ham(&h, &["--backend", alias, "runs", "--json"]).await);
        // The shape of a scoped list is the base's: a list `runways` of one entry, no `runway` member.
        assert!(v.get("runway").is_none(), "{v}");
        let list = v["runways"].as_array().unwrap();
        assert!(
            !list.iter().any(|x| x["backend"] == other),
            "no runway of {other} in the list of {alias}: {v}"
        );
        assert_eq!(list.len(), 1, "one runway, of {alias}: {v}");
        assert_eq!(list[0]["backend"], alias, "{v}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1316_a_scoped_text_list_prints_no_runway_line_of_another_backend() {
    let h = two_stages("scoped-text").await;
    for (alias, other) in [("pilot", "spare"), ("spare", "pilot")] {
        let r = ham(&h, &["--backend", alias, "runs"]).await;
        assert_eq!(r.code, 0, "{}", said(&r));
        assert!(
            !r.err.contains(&format!("runway {other}")),
            "no runway line of {other}: {}",
            said(&r)
        );
        let lines = runway_lines(&r);
        assert!(
            lines
                .iter()
                .all(|l| l.starts_with(&format!("runway {alias}"))),
            "every runway line names {alias}: {}",
            said(&r)
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with(&format!("runway {alias}: about "))),
            "{}",
            said(&r)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1316_the_scoped_runway_equals_the_merged_runway_of_the_same_backend() {
    let h = two_stages("equal").await;
    let merged_json = json_of(&ham(&h, &["runs", "--json"]).await);
    let merged_text = ham(&h, &["runs"]).await;
    assert_eq!(merged_text.code, 0, "{}", said(&merged_text));
    for (alias, want) in [
        (
            "pilot",
            json!({"basis": "median", "basisRuns": 3, "basisSeconds": 3 * H, "runs": 1, "hours": 2.0}),
        ),
        (
            "spare",
            json!({"basis": "median", "basisRuns": 4, "basisSeconds": 5 * H / 2, "runs": 1, "hours": 1.0}),
        ),
    ] {
        let scoped = json_of(&ham(&h, &["--backend", alias, "runs", "--json"]).await);
        let m = entry(&merged_json, alias);
        let s = entry(&scoped, alias);
        assert_eq!(judged(m), want, "merged {alias}: {merged_json}");
        assert_eq!(
            judged(s),
            judged(m),
            "scoped {alias}: {scoped}\nmerged: {merged_json}"
        );

        let text = ham(&h, &["--backend", alias, "runs"]).await;
        assert_eq!(text.code, 0, "{}", said(&text));
        let of_alias: Vec<String> = runway_lines(&merged_text)
            .into_iter()
            .filter(|l| l.starts_with(&format!("runway {alias}")))
            .collect();
        assert!(!of_alias.is_empty(), "{}", said(&merged_text));
        assert_eq!(
            runway_lines(&text),
            of_alias,
            "the scoped lines of {alias} are the merged list's lines of {alias}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1316_a_backend_with_delivered_runs_never_shows_basis_runs_zero() {
    let h = two_stages("no-zero").await;
    let mut lists = vec![json_of(&ham(&h, &["runs", "--json"]).await)];
    for alias in ["pilot", "spare"] {
        lists.push(json_of(
            &ham(&h, &["--backend", alias, "runs", "--json"]).await,
        ));
    }
    for v in &lists {
        for x in v["runways"].as_array().unwrap() {
            assert_ne!(x["basis"], "ceiling", "{v}");
            assert_ne!(x["basisRuns"], 0, "{v}");
        }
    }
    for alias in ["pilot", "spare"] {
        let r = ham(&h, &["--backend", alias, "runs"]).await;
        assert_eq!(r.code, 0, "{}", said(&r));
        assert!(
            !r.err.contains("no delivered run to measure") && !r.err.contains("none queued"),
            "{}",
            said(&r)
        );
    }
}

/// Guard, green at release 5.65 too: the merged list of two backends keeps one runway for each, in config order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1316_the_merged_list_keeps_one_runway_per_backend() {
    let h = two_stages("merged").await;
    let v = json_of(&ham(&h, &["runs", "--json"]).await);
    let backends: Vec<&str> = v["runways"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["backend"].as_str().unwrap())
        .collect();
    assert_eq!(backends, ["pilot", "spare"], "{v}");
    let r = ham(&h, &["runs"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    let heads: Vec<String> = runway_lines(&r)
        .into_iter()
        .filter(|l| l.contains(": about "))
        .collect();
    assert_eq!(heads.len(), 2, "{}", said(&r));
    assert!(
        heads[0].starts_with("runway pilot: about 2.0 h "),
        "{}",
        said(&r)
    );
    assert!(
        heads[1].starts_with("runway spare: about 1.0 h "),
        "{}",
        said(&r)
    );
}

/// Guard: a backend with no run at all keeps the ceiling, in the merged list and scoped to it. At release 5.65 its merged part held and its
/// scoped part failed, because the scoped list also judged the other backend and printed its line first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1316_a_backend_with_no_runs_keeps_its_ceiling_line() {
    let t = now();
    let pilot = serve(pilot_rows(t)).await;
    let idle = serve(Vec::new()).await;
    let h = home("i1316-idle", &tables(&[("pilot", &pilot), ("idle", &idle)]));
    let ceiling = json!({"basis": "ceiling", "basisRuns": 0, "basisSeconds": 86_400, "runs": 0, "hours": 0.0});
    let merged = json_of(&ham(&h, &["runs", "--json"]).await);
    assert_eq!(judged(entry(&merged, "idle")), ceiling, "{merged}");
    let scoped = json_of(&ham(&h, &["--backend", "idle", "runs", "--json"]).await);
    assert_eq!(judged(entry(&scoped, "idle")), ceiling, "{scoped}");
    let r = ham(&h, &["--backend", "idle", "runs"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        runway_lines(&r).first().map(String::as_str),
        Some("runway idle: none queued"),
        "{}",
        said(&r)
    );
}

/// One stage reached under two aliases (two path prefixes of one port, told apart from two stages by the run ids both list, issue 1302):
/// the merged list has one runway named `pilot` with `aliases`, and a list scoped to either alias has one runway of that alias alone,
/// with the numbers of the merged one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1316_a_list_scoped_to_one_alias_of_a_stage_has_the_numbers_of_its_merged_runway() {
    let one = serve(pilot_rows(now())).await;
    let also = one.replacen("/direct", "/also", 1);
    let h = home(
        "i1316-aliases",
        &tables(&[("pilot", &one), ("copilot", &also)]),
    );
    let merged = json_of(&ham(&h, &["runs", "--json"]).await);
    let list = merged["runways"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{merged}");
    assert_eq!(list[0]["aliases"], json!(["pilot", "copilot"]), "{merged}");
    for alias in ["pilot", "copilot"] {
        let scoped = json_of(&ham(&h, &["--backend", alias, "runs", "--json"]).await);
        let only = scoped["runways"].as_array().unwrap();
        assert_eq!(only.len(), 1, "{scoped}");
        assert_eq!(only[0]["backend"], alias, "{scoped}");
        // The user guide (issue 1316): a list scoped to one alias of a stage that two aliases reach names only that alias.
        assert!(only[0].get("aliases").is_none(), "{scoped}");
        assert_eq!(
            judged(&only[0]),
            judged(&list[0]),
            "{scoped}\nmerged: {merged}"
        );
    }
}
