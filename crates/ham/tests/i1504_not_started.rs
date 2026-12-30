//! Issue 1504, through the real binary against the stand-in stage: a run whose attached file the scan refused, so the engine never started.
//! The service stores it `blocked` in the phase `planning`, and the start line and `ham continue --review` that follow it, `ham watch
//! --once`, `ham runs`, `ham pull` and the Runs screen say `did not start` with the reason, and no code is 0. A run that an earlier stage
//! stored as `complete` reads as it was stored.
#![allow(clippy::unwrap_used)]

use crate::chatfx::screen;
use crate::home::{self, Home, ham, json_lines, text};
use crate::support::{self, Fake, MODEL};
use ham::tui::{App, DirectSettings, Msg};
use ham_core::run_index::{RunIndexItem, search_sk};
use ham_core::runfilter::{IndexedRead, RunsRead};
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;

const WHY: &str =
    "the scan of the attached files found 1 line(s) the delivery's secret scan would flag";
const HEAD: &str = "c20355ae3600aaaabbbbccccddddeeeeffff0000";

/// The stage's end of `run`, a run of `engine` that the scan stopped: the events, the Run item and the search item.
fn stop_at_the_scan(fake: &Fake, run: &str, engine: &str, earlier_stage: bool) {
    let label = format!("{engine} did not start");
    let status = if earlier_stage { "complete" } else { "blocked" };
    let say = |t, v| fake.mem.harness(run, t, v);
    say(
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": engine.to_lowercase(), "modelId": MODEL}),
    );
    if !earlier_stage {
        say(
            EventType::GoalBlocked,
            json!({"reason": format!("{label} ({WHY})")}),
        );
    }
    let phase = if earlier_stage {
        "delivering"
    } else {
        "planning"
    };
    say(
        EventType::GoalStatus,
        json!({"status": status, "phase": phase}),
    );
    if earlier_stage {
        let bytes = support::zip_bytes(3000);
        let size = bytes.len();
        let (id, sha) = fake.mem.deliverable(run, bytes);
        say(
            EventType::DeliveryReady,
            json!({"artifactId": id, "sha256": sha, "sizeBytes": size}),
        );
    }
    let mut g = fake.mem.inner.lock().unwrap();
    let item = g.runs.get_mut(run).unwrap();
    item.status = serde_json::from_value(json!(status)).unwrap();
    item.phase = serde_json::from_value(json!(phase)).unwrap();
    item.status_reason = (!earlier_stage).then(|| format!("blocked: {label} ({WHY})"));
    let key = (
        item.owner_principal_arn.clone(),
        search_sk(&item.created_at, run),
    );
    let made = RunIndexItem {
        run_id: run.into(),
        created_at: item.created_at.clone(),
        ..RunIndexItem::default()
    };
    g.index.entry(key).or_insert(made).outcome = Some(label.clone());
    drop(g);
    say(
        EventType::RunCompleted,
        json!({"status": status, "outcome": "stopped_setup_failed", "label": label, "detail": WHY}),
    );
}

/// `ham` with `line` and an attached file, while the stage stops the run it starts at the scan. The run's id and what `ham` said.
async fn started_and_stopped(fake: &Arc<Fake>, h: &Home, line: &[&str]) -> (String, Output) {
    let notes = h.root.join("notes.md");
    std::fs::write(&notes, "one line\n").unwrap();
    let before = fake.mem.run_ids();
    let stage = tokio::spawn({
        let fake = fake.clone();
        async move {
            loop {
                let new = fake.mem.run_ids().into_iter().find(|r| !before.contains(r));
                if let Some(run) = new {
                    stop_at_the_scan(&fake, &run, "Cline", false);
                    return run;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    });
    let tail = [
        "--attach",
        notes.to_str().unwrap(),
        "--model",
        MODEL,
        "--no-rules",
    ];
    let o = ham(h, &[line, &tail].concat()).await;
    let sent = fake.mem.posts("/v1/direct/runs").pop().unwrap();
    let sent: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(sent["attachments"][0]["name"], "notes.md", "{sent}");
    (stage.await.unwrap(), o)
}

/// The rows of `ham runs --json`.
async fn listed(h: &Home) -> Vec<Value> {
    let page = json_lines(&ham(h, &["runs", "--json"]).await).remove(0);
    page["runs"].as_array().unwrap().clone()
}

/// What every command says of `run`, a run of `engine` that did not start.
async fn assert_did_not_start(h: &Home, run: &str, engine: &str) {
    let line = text(&ham(h, &["runs"]).await.stdout);
    let line = line
        .lines()
        .find(|l| l.starts_with(run))
        .unwrap()
        .to_string();
    assert!(
        line.contains("  blocked (did not start)  "),
        "TRIGGER PRESENT: {line}"
    );
    assert!(
        line.contains(&format!("  blocked: {engine} did not start")),
        "{line}"
    );
    let rows = listed(h).await;
    let row = rows.iter().find(|r| r["runId"] == run).unwrap();
    let once = ham(h, &["watch", run, "--once", "--json"]).await;
    assert_eq!(once.status.code(), Some(12), "{}", text(&once.stderr));
    let view = &json_lines(&once)[0]["run"];
    for v in [row, view] {
        assert_eq!(v["status"], "blocked", "{v}");
        assert_eq!(v["phase"], "did not start", "{v}");
        assert!(
            v["statusReason"].as_str().unwrap().starts_with("blocked: "),
            "{v}"
        );
        assert!(v.get("finalMessageFrom").is_none(), "{v}");
    }
    assert_eq!(view["completed"], false, "{view}");
    assert!(
        view["statusReason"].as_str().unwrap().contains(WHY),
        "{view}"
    );
    assert!(line.contains(WHY), "{line}");
    assert!(row["statusReason"].as_str().unwrap().contains(WHY), "{row}");
    let once = ham(h, &["watch", run, "--once"]).await;
    assert_eq!(once.status.code(), Some(12));
    let once = text(&once.stdout);
    assert!(once.starts_with(&format!("run {run} blocked (did not start) ")));
    let reason = format!("blocked: {engine} did not start ({WHY})");
    assert!(
        once.lines().any(|l| l == reason),
        "TRIGGER PRESENT: no reason: {once}"
    );
    let pull = ham(h, &["pull", run]).await;
    let said = text(&pull.stderr);
    assert_eq!(pull.status.code(), Some(1), "{said}");
    assert!(
        said.contains(&format!("run {run} did not start")) && said.contains(WHY),
        "TRIGGER PRESENT: {said}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1504_ham_run_stopped_by_the_attachment_scan_did_not_start() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1504-run");
    let line = ["Review the notes", "--s3-only", "--direct"];
    let (run, o) = started_and_stopped(&fake, &h, &line).await;
    let said = text(&o.stdout);
    assert_eq!(o.status.code(), Some(12), "TRIGGER PRESENT: {said}");
    assert!(
        said.contains(&format!("Run       {run} blocked (did not start)")),
        "{said}"
    );
    assert!(said.contains(&format!("Detail    {WHY}")), "{said}");
    assert_did_not_start(&h, &run, "Cline").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1504_ham_continue_review_stopped_by_the_attachment_scan_did_not_start() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1504-review");
    let reviewed = home::new_run(&fake, "add-a-function").await;
    fake.mem.finish_run(&reviewed);
    let bundle = format!("# v2 git bundle\n{HEAD} refs/heads/harness/{reviewed}\n\nPACK");
    fake.mem
        .put_object(&s3::verified_bundle_key(&reviewed), bundle.into_bytes());
    let changes = json!({"schemaVersion": 1, "runId": reviewed, "headSha": HEAD, "base": {"kind": "commit", "sha": "2".repeat(40)},
        "total": 1, "omitted": 0, "files": [{"path": "src/calc.py", "status": "M"}]});
    fake.mem.put_object(
        &ham_core::head::changes_key(&reviewed),
        changes.to_string().into_bytes(),
    );
    let line = [
        "continue",
        &reviewed,
        "--review",
        "Look at the notes.",
        "--json",
    ];
    let (run, o) = started_and_stopped(&fake, &h, &line).await;
    assert_eq!(
        o.status.code(),
        Some(12),
        "TRIGGER PRESENT: {}",
        text(&o.stdout)
    );
    let last = json_lines(&o).pop().unwrap();
    assert_eq!(last["exitCode"], 12, "{last}");
    assert_eq!(last["run"]["status"], "blocked", "{last}");
    assert_eq!(last["run"]["completed"], false, "{last}");
    assert_did_not_start(&h, &run, "Cline").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1504_every_command_says_did_not_start_with_the_engines_own_name() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1504-list");
    let run = home::new_run(&fake, "review-the-notes").await;
    stop_at_the_scan(&fake, &run, "OpenCode", false);
    assert_did_not_start(&h, &run, "OpenCode").await;
}

/// What the service stored is what every output says: a run stored `complete` with a zip is complete and delivered, whatever its label.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1504_a_run_stored_as_complete_reads_as_it_was_stored() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1504-stored");
    let run = home::new_run(&fake, "review-the-notes").await;
    stop_at_the_scan(&fake, &run, "Cline", true);
    let once = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let view = &json_lines(&once)[0]["run"];
    assert_eq!(once.status.code(), Some(0), "TRIGGER PRESENT: {view}");
    let row = listed(&h).await.remove(0);
    for v in [view, &row] {
        assert_eq!(v["status"], "complete", "TRIGGER PRESENT: {v}");
        assert_eq!(v["phase"], "delivered", "{v}");
        assert!(v.get("statusReason").is_none(), "{v}");
    }
    assert_eq!(view["completed"], true, "{view}");
    let pull = ham(&h, &["pull", &run]).await;
    let card = text(&pull.stdout);
    let first = format!("Run       {run} complete (delivered)");
    assert!(card.contains(&first), "TRIGGER PRESENT: {card}");
    assert_eq!(pull.status.code(), Some(0), "{card}");
}

/// The Runs screen reads the row alone: the PHASE cell holds the whole words, and the note under the table says why, also for a run that
/// waited for another one and stores no reason.
#[test]
fn i1504_the_runs_screen_says_did_not_start_with_the_reason() {
    let before = "01K6A0000000000000000000S8";
    for (extra, why) in [
        (
            json!({"statusReason": "blocked: Cline did not start (the rules differ)"}),
            "blocked: Cline did not start (the rules differ)".to_string(),
        ),
        (
            json!({"startWhen": {"afterRun": before}}),
            format!("blocked: did not start (waited for run {before})"),
        ),
    ] {
        let mut row = json!({"runId": "01K6A0000000000000000000R1", "status": "blocked", "phase": "planning",
            "target": {"mode": "s3-only"}, "createdAt": "2026-12-29T02:00:00Z",
            "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test"});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.update(Msg::RunsIndexed(Ok(IndexedRead {
            read: RunsRead::All(vec![serde_json::from_value(row).unwrap()]),
            index: vec![],
        })));
        let shown = screen(&app, 400, 30);
        let line = shown.lines().find(|l| l.contains("s3-only")).unwrap();
        assert!(
            line.contains(" did not start "),
            "TRIGGER PRESENT: the phase cell: {line}"
        );
        assert!(shown.contains(&why), "TRIGGER PRESENT: the note: {shown}");
        // A narrow table has no PHASE column: the note under it says so.
        let narrow = screen(&app, 130, 30);
        assert!(narrow.contains("phase did not start"), "{narrow}");
    }
}

/// A run that waited for another run has no stored reason: its row says what it waited for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1504_a_held_run_that_never_started_names_what_it_waited_for() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1504-held");
    let run = home::new_run(&fake, "review-the-notes").await;
    stop_at_the_scan(&fake, &run, "Cline", false);
    {
        let mut g = fake.mem.inner.lock().unwrap();
        let item = g.runs.get_mut(&run).unwrap();
        item.status_reason = None;
        item.start_when =
            serde_json::from_value(json!({"afterRun": "01K6A0000000000000000000S8"})).unwrap();
    }
    let rows = listed(&h).await;
    assert_eq!(
        rows[0]["phase"], "did not start",
        "TRIGGER PRESENT: {}",
        rows[0]
    );
    assert_eq!(
        rows[0]["statusReason"],
        "blocked: did not start (waited for run 01K6A0000000000000000000S8)"
    );
    // `ham watch` reads the reason the events give.
    let once = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let view = &json_lines(&once)[0]["run"];
    let reason = format!("blocked: Cline did not start ({WHY})");
    assert_eq!(view["statusReason"], reason, "{view}");
}

/// The row alone: the stored status and phase say it, never the label, the number of the session or the words of the reason.
#[test]
fn i1504_a_row_did_not_start_only_when_the_service_stored_it_so() {
    let line = |phase: &str, label: &str| {
        let summary = serde_json::from_value(json!({"runId": "R1", "status": "blocked", "phase": phase, "target": {"mode": "s3-only"},
            "createdAt": "2026-12-29T02:00:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
            "session": 3, "statusReason": "blocked: secret a.txt: flagged"}))
        .unwrap();
        let item = RunIndexItem {
            outcome: Some(label.into()),
            ..RunIndexItem::default()
        };
        ham::cli::runs_row_line(&ham_core::run_index::RunRow::new(summary, Some(&item)))
    };
    let never = line("planning", "Codex did not start");
    assert!(
        never.contains("  blocked (did not start)  "),
        "TRIGGER PRESENT: {never}"
    );
    // The work of a session that hung after its prompt, whose delivery was refused.
    let refused = line("delivering", "Cline did not start");
    assert!(refused.contains("  blocked (delivering)  "), "{refused}");
}

/// Pins what stays: a run whose engine started and changed nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1504_a_run_that_started_and_changed_nothing_keeps_its_words() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1504-started");
    let run = home::new_run(&fake, "review-the-notes").await;
    let none = harness_protocol::direct::DirectOutcome::StoppedNoChanges;
    fake.mem.complete_direct_run(&run, none, None);
    fake.mem.finish_run(&run);
    let once = ham(&h, &["watch", &run, "--once", "--json"]).await;
    assert_eq!(once.status.code(), Some(0));
    let view = &json_lines(&once)[0]["run"];
    assert_eq!(view["status"], json!(GoalStatus::Complete), "{view}");
    assert_eq!(view["completed"], true, "{view}");
    assert_eq!(view["phase"], "delivered", "{view}");
}
