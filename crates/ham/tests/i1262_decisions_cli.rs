//! Issue 1262: `ham decisions` against the fake stage, as a script runs it. The list prints the open records of the user's runs, needed-by
//! time first, each with its run, question, pick, time, what happens without an answer and how to answer it (`ham say` for a run that works,
//! `ham continue` for a run that ended). `--json` prints the stage's answer; `--download <file>` writes one Markdown file with every open
//! record and nothing else. Engine text that holds a terminal escape is printed made safe. A stage that predates the route gives one
//! sentence that names `ham update` and exits non-zero. An older client's reader of the events skips the new event type.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::decisions::{DecisionsItem, bounded};
use harness_protocol::store::RunItem;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{AKID, Fake, ME, REGION, SECRET, TOKEN};

const WORKS: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const ENDED: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3B";
const NOT_MINE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3C";
const OTHER: &str = "arn:aws:sts::111122223333:assumed-role/Admin/someone";

fn record(question: &str, needed_by: &str) -> String {
    format!(
        "Question: {question}\nOptions:\n- a: one way\n- b: the other way\nPick: a\nNeeded by: {needed_by}\nWithout an answer: the run keeps a\n"
    )
}

fn run_item(id: &str, owner: &str, status: &str) -> RunItem {
    serde_json::from_value(json!({
        "runId": id, "ownerPrincipalArn": owner, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": status, "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-12-09T10:00:00Z", "version": 3
    }))
    .unwrap()
}

fn seed(fake: &Fake, run: &str, owner: &str, status: &str, files: &[(&str, String)]) {
    let mut g = fake.mem.inner.lock().unwrap();
    g.runs.insert(run.into(), run_item(run, owner, status));
    g.decisions.insert(
        run.into(),
        DecisionsItem {
            run_id: run.into(),
            agent_id: "direct".into(),
            event_id: "01K5ZQ4T8M3N6P7R9S0V1W2X3Z".into(),
            records: bounded(
                files
                    .iter()
                    .map(|(p, t)| ((*p).to_string(), t.clone().into_bytes()))
                    .collect(),
            ),
        },
    );
}

fn world(fake: &Fake) {
    seed(
        fake,
        WORKS,
        ME,
        "active",
        &[
            (
                ".ham/decisions/market.md",
                record("Which market first?", "2026-12-11T09:00Z"),
            ),
            (
                ".ham/decisions/escape.md",
                record(
                    "Pay with \u{1b}[31mred\u{1b}[0m money?",
                    "2026-12-10T08:00Z",
                ),
            ),
            (
                ".ham/decisions/done.md",
                format!(
                    "{}Answer: b\n",
                    record("Done already?", "2026-12-09T08:00Z")
                ),
            ),
        ],
    );
    seed(
        fake,
        ENDED,
        ME,
        "complete",
        &[(
            ".ham/decisions/account.md",
            record("Which account pays?", "2026-12-10T12:00Z"),
        )],
    );
    seed(
        fake,
        NOT_MINE,
        OTHER,
        "active",
        &[(
            ".ham/decisions/x.md",
            record("Not yours?", "2026-12-01T00:00Z"),
        )],
    );
}

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> support::Scratch {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    root
}

/// The program with `args`, as a script runs it (no terminal), ended after 60 s: a command that follows a run that never ends would hang.
async fn ham(root: &Path, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", root)
        .env("HOME", root)
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("the command did not return within 60 s")
        .unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1262_the_list_prints_the_open_records_needed_by_first_with_how_to_answer_each() {
    let fake = Fake::start_with(false).await;
    world(&fake);
    let root = home(&fake, "i1262-list");
    let o = ham(&root, &["decisions"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = stdout(&o);
    let escape = out.find("escape.md").expect("the escape record");
    let account = out.find("account.md").expect("the account record");
    let market = out.find("market.md").expect("the market record");
    assert!(
        escape < account && account < market,
        "needed-by order\n{}",
        said(&o)
    );
    assert!(
        !out.contains("done.md"),
        "an answered record is not open\n{}",
        said(&o)
    );
    assert!(
        !out.contains("Not yours"),
        "another caller's run\n{}",
        said(&o)
    );
    assert!(
        !out.contains('\u{1b}'),
        "engine text is made safe\n{}",
        said(&o)
    );
    for want in [
        WORKS,
        ENDED,
        "Which account pays?",
        "Pick: a",
        "Needed by: 2026-12-10T12:00Z",
        "Without an answer: the run keeps a",
        &format!("ham say {WORKS} '<your answer>'"),
        &format!("ham continue {ENDED} '<your answer>'"),
    ] {
        assert!(out.contains(want), "{want}\n{}", said(&o));
    }
    assert!(
        !out.contains(&format!("ham say {ENDED}")),
        "no message to a run that ended\n{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1262_json_prints_the_stages_answer_as_one_document() {
    let fake = Fake::start_with(false).await;
    world(&fake);
    let root = home(&fake, "i1262-json");
    let o = ham(&root, &["decisions", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let v: Value = serde_json::from_str(stdout(&o).trim()).expect("one JSON document");
    let paths: Vec<&str> = v["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            ".ham/decisions/escape.md",
            ".ham/decisions/account.md",
            ".ham/decisions/market.md"
        ]
    );
    assert_eq!(v["decisions"][1]["runId"], ENDED);
    assert_eq!(v["decisions"][1]["runStatus"], "complete");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1262_download_writes_one_markdown_file_with_every_open_record_and_nothing_else() {
    let fake = Fake::start_with(false).await;
    world(&fake);
    let root = home(&fake, "i1262-download");
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let file = work.join("open.md");
    let o = ham(&root, &["decisions", "--download", file.to_str().unwrap()]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# Open decisions\n"), "{text}");
    for want in [
        "Which market first?",
        "Which account pays?",
        "Pay with",
        WORKS,
        ENDED,
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert!(!text.contains("Done already?"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    let names: Vec<String> = std::fs::read_dir(&work)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["open.md"], "one file and no other");
    assert!(stdout(&o).contains("open.md"), "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1262_a_stage_without_the_route_gives_one_sentence_naming_ham_update() {
    let fake = Fake::start_with(false).await;
    fake.faults.decisions_missing.store(true, Ordering::SeqCst);
    let root = home(&fake, "i1262-old-stage");
    let o = ham(&root, &["decisions"]).await;
    assert_ne!(o.status.code(), Some(0), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    let lines: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 1, "{}", said(&o));
    assert!(lines[0].contains("ham update"), "{}", said(&o));
}

/// One page, answered once: the events route as a stage serves it.
struct OnePage(std::sync::Mutex<Option<Vec<u8>>>);

impl ham::http::ControlPlane for OnePage {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<ham::http::Response, ham::http::TransportError> {
        match self.0.lock().unwrap().take() {
            Some(body) => Ok(ham::http::Response {
                status: 200,
                headers: Default::default(),
                body,
            }),
            None => Err(ham::http::TransportError::Refused("one page only".into())),
        }
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<ham::http::Response, ham::http::TransportError> {
        Err(ham::http::TransportError::Refused("no objects here".into()))
    }
}

async fn read_page(types: [&str; 3]) -> harness_protocol::api::v1::EventsPage {
    let ev = |n: usize, ty: &str| {
        json!({"schemaVersion": 1, "eventId": format!("01J9ZZZZZZ00000000000000{n:02}"), "runId": WORKS, "agentId": "direct",
               "seq": n, "ts": "2026-12-09T12:00:00Z", "type": ty, "authority": "agent",
               "payload": {"kind": "inline", "value": {"records": []}}})
    };
    let page =
        json!({"events": types.iter().enumerate().map(|(i, t)| ev(i + 1, t)).collect::<Vec<_>>()});
    let plane = std::sync::Arc::new(OnePage(std::sync::Mutex::new(Some(
        page.to_string().into_bytes(),
    ))));
    let api = ham::api::Api::new(plane).with_retry(ham::api::Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    api.events(WORKS, 28, None).await.unwrap()
}

#[tokio::test]
async fn i1262_an_older_clients_reader_skips_the_new_event_and_reads_the_events_behind_it() {
    // This client knows `decision.records`: the page decodes whole.
    let known = read_page(["turn.started", "decision.records", "turn.ended"]).await;
    let types: Vec<&str> = known.events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(types, ["turn.started", "decision.records", "turn.ended"]);
    // A client built before the type has no name for it, as this one has none for a type of a later release: the reader of
    // `crates/ham/src/api.rs` leaves it out, keeps the events behind it and moves the cursor past it (no decode error, no stall).
    let older = read_page(["turn.started", "decision.records.later", "turn.ended"]).await;
    let types: Vec<&str> = older.events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(types, ["turn.started", "turn.ended"]);
    assert_eq!(
        older.next_after.as_deref(),
        Some("01J9ZZZZZZ0000000000000003")
    );
    let _ = (Path::new("."), PathBuf::new());
}

/// Issue 1536: the list reads every run, however many calls that takes, and says that some runs could not be read only when a read
/// failed; the same command again then lists what was missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1536_the_list_reaches_every_run_and_asking_again_reads_the_one_that_failed() {
    const LEFT_OUT: &str = "some runs could not be read or were left out: ask again for the rest";
    let fake = Fake::start_with(false).await;
    // Pages of one run: the stage reads ten a call, so the oldest run is beyond the first call.
    fake.mem.runs_page.store(1, Ordering::SeqCst);
    let ids: Vec<String> = (0..12)
        .map(|n| format!("01K5ZQ4T8M3N6P7R9S0V1W{n:04}"))
        .collect();
    for id in &ids {
        seed(&fake, id, ME, "active", &[]);
    }
    let (oldest, newest) = (&ids[0], &ids[11]);
    for (id, by) in [(oldest, "2026-12-10T08:00Z"), (newest, "2026-12-11T08:00Z")] {
        let files = [(".ham/decisions/a.md", record("Which market?", by))];
        seed(&fake, id, ME, "active", &files);
    }
    fake.mem.inner.lock().unwrap().decisions_down_for = Some(newest.clone());
    let root = home(&fake, "i1536-rest");
    let first = ham(&root, &["decisions"]).await;
    let out = stdout(&first);
    assert!(out.contains(oldest.as_str()), "{}", said(&first));
    assert!(!out.contains(newest.as_str()), "{}", said(&first));
    assert!(out.trim_end().ends_with(LEFT_OUT), "{}", said(&first));
    fake.mem.inner.lock().unwrap().decisions_down_for = None;
    let again = ham(&root, &["decisions"]).await;
    let out = stdout(&again);
    let at = |id: &String| out.find(id.as_str()).expect("the run is listed");
    assert!(at(oldest) < at(newest), "needed-by order\n{}", said(&again));
    assert!(!out.contains(LEFT_OUT), "{}", said(&again));
}
