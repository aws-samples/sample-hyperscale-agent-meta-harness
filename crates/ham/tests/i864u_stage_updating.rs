//! Issue 864: while a stage updates, a person sees it before a start is refused. `GET /v1/limits` says `updating` (protocol 1.95.0): `ham doctor`
//! prints one line, the note row of the Runs screen says the same, and `ham doctor --json` and `ham runs --json` carry the member. A stage that
//! sends none (an older one, or one that does not update) shows nothing.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::tui::{App, DirectSettings, Msg};
use harness_protocol::limits::LimitsResponse;
use home::{Home, ham, home, json_lines, new_run, text};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use support::Fake;

const WORDS: &str = "This stage is being updated. Active runs go on; a new start may wait in the stage's queue or be refused. Try again in a few minutes.";

/// What the stage answers to `GET /v1/limits`.
fn answers(fake: &Fake, body: Value) {
    *fake.faults.limits_answer.lock().unwrap() = Some(body.to_string());
}

async fn json_of(h: &Home, args: &[&str]) -> Value {
    let o = ham(h, args).await;
    assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
    json_lines(&o).remove(0)
}

/// The lines of `ham doctor` that name the update.
async fn doctor_lines(h: &Home) -> Vec<String> {
    let o = ham(h, &["doctor"]).await;
    assert_eq!(o.status.code(), Some(0), "advice never fails the command");
    let out = text(&o.stdout);
    out.lines()
        .filter(|l| l.contains("updat"))
        .map(str::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_the_doctor_says_in_one_line_that_the_stage_is_updating() {
    let fake = Fake::start().await;
    let h = home(&fake, "i864u-doctor");
    answers(&fake, json!({"updating": true}));
    assert_eq!(
        doctor_lines(&h).await,
        [format!("WARN stage-updating {WORDS}")]
    );
    assert_eq!(json_of(&h, &["doctor", "--json"]).await["updating"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_runs_json_carries_the_member_in_each_form_of_the_list() {
    let fake = Fake::start().await;
    let h = home(&fake, "i864u-runs");
    new_run(&fake, "i864u-list").await;
    answers(&fake, json!({"updating": true}));
    for args in [
        &["runs", "--json"][..],
        &["runs", "--q", "i864u-list", "--json"],
        &["runs", "--ref", "jira:ABC-1", "--json"],
    ] {
        let v = json_of(&h, args).await;
        assert_eq!(v["updating"], true, "{args:?}: {v}");
        assert!(v["runs"].is_array(), "{args:?}: {v}");
    }
}

/// A home whose config names the two stages as backends, `work` first.
fn two(work: &Fake, spare: &Fake, label: &str) -> Home {
    let h = home(work, label);
    let mut config = "configVersion = 1\n".to_string();
    for (alias, fake) in [("work", work), ("spare", spare)] {
        config.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint,
            support::REGION
        ));
    }
    std::fs::write(h.config.join("ham/config.toml"), config).unwrap();
    h
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_several_backends_name_the_one_that_updates() {
    let (work, spare) = (Fake::start().await, Fake::start().await);
    let h = two(&work, &spare, "i864u-doctor-two");
    let v = json_of(&h, &["doctor", "--json"]).await;
    assert_eq!(v.get("updating"), None, "{v}");
    answers(&spare, json!({"updating": true}));
    assert_eq!(
        doctor_lines(&h).await,
        [format!("WARN stage-updating spare: {WORDS}")]
    );
    assert_eq!(json_of(&h, &["doctor", "--json"]).await["updating"], true);
    // The list asks the backend it names, else each one (issue 1541).
    for (args, updates) in [
        (&["runs", "--json"][..], true),
        (&["runs", "--backend", "spare", "--json"], true),
        (&["runs", "--backend", "work", "--json"], false),
    ] {
        let v = json_of(&h, args).await;
        assert_eq!(v.get("updating").is_some(), updates, "{args:?}: {v}");
    }
}

/// Issue 1541: the ones that update are named in the order of the config file, as every list of backends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1541_the_backends_that_update_are_named_in_the_order_of_the_config() {
    let (work, spare) = (Fake::start().await, Fake::start().await);
    let h = two(&work, &spare, "i1541-order");
    answers(&work, json!({"updating": true}));
    answers(&spare, json!({"updating": true}));
    let v = json_of(&h, &["runs", "--json"]).await;
    assert_eq!(v["updatingBackends"], json!(["work", "spare"]), "{v}");
}

/// The read of whether the stage updates comes after the list. When it fails, the backend is not named as one that did not answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_a_failed_read_after_the_list_says_nothing_about_the_backend() {
    let (work, spare) = (Fake::start().await, Fake::start().await);
    let h = two(&work, &spare, "i864u-runs-two");
    for args in [
        &["runs", "--json"][..],
        &["runs", "--q", "x", "--json"],
        &["runs", "--ref", "jira:ABC-1", "--json"],
    ] {
        let done = work.faults.v1_calls.load(Ordering::SeqCst);
        work.faults.v1_fail_from.store(done + 2, Ordering::SeqCst);
        let o = ham(&h, args).await;
        assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
        let calls = work.faults.v1_calls.load(Ordering::SeqCst) - done;
        assert_eq!(calls, 2, "TRIGGER PRESENT: the list, then the failed read");
        assert!(!text(&o.stderr).contains("work"), "{}", text(&o.stderr));
        assert!(!text(&o.stdout).contains("updating"));
    }
}

/// The last rows of the Runs screen, as one line of words.
fn note(app: &App) -> String {
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let rows = (16..24).map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>());
    rows.collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn limits(updating: bool) -> Msg {
    Msg::Limits(Ok(LimitsResponse {
        updating,
        ..LimitsResponse::default()
    }))
}

#[test]
fn i864u_the_note_row_of_the_runs_screen_says_that_the_stage_is_updating() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.update(Msg::Runs(Ok(vec![])));
    let usual = note(&app);
    app.update(limits(true));
    assert!(note(&app).contains(WORDS), "{}", note(&app));
    // The update ended, or the read failed: the usual note is back.
    app.update(limits(false));
    assert_eq!(note(&app), usual);
    app.update(limits(true));
    app.update(Msg::Limits(Err("no such route".into())));
    assert_eq!(note(&app), usual);
}

/// Issue 1541: a run that waits for the person comes before the word of the update.
#[test]
fn i1541_the_note_of_a_stage_that_updates_says_first_how_many_runs_need_input() {
    let run = |id: &str| {
        serde_json::from_value(json!({"runId": id, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
            "createdAt": "2026-10-14T19:30:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b",
            "needsInput": {"requestId": "01M5A2R7K3C9XJ4D8E6FQ0WT1N", "reason": "engine_stop", "title": "Cline stopped",
                "expiresAt": "2026-10-14T20:30:00Z"}}))
        .unwrap()
    };
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs = ["01K6A0000000000000000000A1", "01K6A0000000000000000000B2"];
    app.update(Msg::Runs(Ok(runs.map(run).to_vec())));
    app.update(limits(true));
    let want = format!("2 need input · {WORDS}");
    assert!(note(&app).contains(&want), "{}", note(&app));
}

/// Issue 1541: the read after the list has a few seconds, and a stage that does not answer holds up no other one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1541_runs_json_asks_every_backend_at_once_and_waits_a_few_seconds() {
    let (work, spare) = (Fake::start().await, Fake::start().await);
    let h = two(&work, &spare, "i1541-runs-hang");
    answers(&spare, json!({"updating": true}));
    work.faults.v1_hang_from.store(2, Ordering::SeqCst);
    let began = std::time::Instant::now();
    let v = json_of(&h, &["runs", "--json"]).await;
    let took = began.elapsed().as_secs();
    assert!(took < 12, "the answer came after {took} s");
    assert_eq!(v["updating"], true, "{v}");
    assert_eq!(v["updatingBackends"], json!(["spare"]), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_an_older_stage_shows_nothing_where_an_updating_one_does() {
    let fake = Fake::start().await;
    let h = home(&fake, "i864u-older");
    answers(&fake, json!({"updating": true}));
    assert_eq!(doctor_lines(&h).await.len(), 1, "TRIGGER PRESENT");
    // A stage before the member, then one before the route.
    answers(&fake, json!({"limits": [], "throttled": []}));
    for missing in [false, true] {
        fake.faults.limits_missing.store(missing, Ordering::SeqCst);
        assert_eq!(doctor_lines(&h).await, Vec::<String>::new());
        for args in [["doctor", "--json"], ["runs", "--json"]] {
            let v = json_of(&h, &args).await;
            assert_eq!(v.get("updating"), None, "{args:?}: {v}");
        }
    }
}
