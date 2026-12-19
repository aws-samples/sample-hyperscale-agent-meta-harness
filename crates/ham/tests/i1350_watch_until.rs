//! Issue 1350: `ham watch --session <name> --until <kind>[,<kind>...] [--no-progress-after <minutes>]`, the waiter that wakes a coordinator
//! before a batch ends, on the stand-in stage (the real control-api handler) with a session of four runs. One run's head is stored
//! (a harness `run.waiting` of kind `artifact-ready`) and another run's session has recorded nothing for longer than the threshold
//! (`progress` of the summary) while the other runs are still active. `--until artifact_ready` exits 0 with the first; `--until complete`
//! exits 3 with the `no_progress` blocker, which it was not told to wait for. After `--ack` the next call prints the next transition; a
//! new process replays what nobody acknowledged; a transition is printed once per process, also when the stage holds its event twice;
//! and nothing is lost. Without a threshold no `no_progress` transition appears. The calls send only GETs and the POST of `--ack`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::envelope::{EventType, Payload};
use home::{Home, ham, json_lines, text};
use serde_json::{Value, json};
use std::process::Output;
use support::Fake;

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

/// A run started by the program as a script starts it, with `--session`, returning at once.
async fn start(h: &Home, prompt: &str, session: &str) -> String {
    let o = ham(
        h,
        &[
            prompt,
            "--s3-only",
            "--direct",
            "--model",
            support::MODEL,
            "--no-rules",
            "--no-follow",
            "--session",
            session,
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let line = json_lines(&o)
        .into_iter()
        .find(|l| l["runId"].is_string())
        .unwrap();
    line["runId"].as_str().unwrap().to_string()
}

/// The newest event of `run` of `t`, by id.
fn newest(fake: &Fake, run: &str, t: EventType) -> String {
    let g = fake.mem.inner.lock().unwrap();
    g.events
        .iter()
        .filter(|e| e.run_id == run && e.event_type == t)
        .map(|e| e.event_id.clone())
        .max()
        .unwrap()
}

/// run-session's word that the head of the run's session 1 is stored.
fn stored(fake: &Fake, run: &str) -> String {
    fake.mem.harness(
        run,
        EventType::RunWaiting,
        json!({"kind": "artifact-ready", "session": 1, "headSha": HEAD, "source": "final",
            "object": format!("runs/{run}/agents/direct/turns/1/bundle")}),
    );
    newest(fake, run, EventType::RunWaiting)
}

/// One event of the run's session (the stand-in's clock is months behind, so it is old by the service's clock).
fn progressed(fake: &Fake, run: &str) -> String {
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "message", "text": "building"}),
    );
    newest(fake, run, EventType::TurnProgress)
}

fn complete(fake: &Fake, run: &str) -> String {
    fake.mem.complete_run(run, true).unwrap();
    fake.mem.finish_run(run);
    let g = fake.mem.inner.lock().unwrap();
    g.events
        .iter()
        .filter(|e| e.run_id == run && e.event_type == EventType::GoalStatus)
        .find(|e| matches!(&e.payload, Payload::Inline { value } if value["status"] == "complete"))
        .map(|e| e.event_id.clone())
        .unwrap()
}

/// One `--until` call: its exit code and its one transition line.
async fn until(h: &Home, extra: &[&str]) -> (Option<i32>, Value) {
    let mut args = vec!["watch", "--session", "s1", "--json", "--until"];
    args.extend_from_slice(extra);
    let o = ham(h, &args).await;
    assert_eq!(
        text(&o.stdout).lines().count(),
        1,
        "TRIGGER: one line per call: {}",
        said(&o)
    );
    let lines = json_lines(&o);
    assert_eq!(lines[0]["session"], json!("s1"), "{}", said(&o));
    (o.status.code(), lines[0]["transition"].clone())
}

async fn ack(h: &Home, run: &str, id: &str) -> Output {
    ham(
        h,
        &["watch", "--session", "s1", "--ack", &format!("{run}:{id}")],
    )
    .await
}

/// Every request after `after` is a GET, but the POST of `--ack`.
fn only_reads_and_acks(fake: &Fake, after: usize) {
    for s in fake.mem.seen().into_iter().skip(after) {
        if s.path.starts_with("/objects/") {
            continue;
        }
        assert!(
            s.method == "GET" || (s.method == "POST" && s.path.ends_with("/watch/ack")),
            "{} {}",
            s.method,
            s.path
        );
    }
}

/// The stage holds the event `id` twice, as a delivery that came again.
fn twice(fake: &Fake, id: &str) {
    let mut g = fake.mem.inner.lock().unwrap();
    let e = g.events.iter().find(|e| e.event_id == id).cloned().unwrap();
    g.events.push(e);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1350_four_runs_wake_the_coordinator_before_the_batch_ends() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1350-until");
    let mut runs = Vec::new();
    for i in 0..4 {
        runs.push(start(&h, &format!("Write file {i}"), "s1").await);
    }
    let seen_before = fake.mem.seen().len();
    // Run 1's session goes quiet (its one event is old); run 0's head is stored after it; runs 2 and 3 work on.
    let quiet = progressed(&fake, &runs[1]);
    let ready = stored(&fake, &runs[0]);
    twice(&fake, &ready);
    assert!(quiet < ready);
    // Without a threshold no no_progress transition exists: the artifact is the first, and the call exits 0.
    let (code, t) = until(&h, &["artifact_ready"]).await;
    assert_eq!(code, Some(0), "{t}");
    assert_eq!(
        (
            t["runId"].clone(),
            t["transitionId"].clone(),
            t["kind"].clone()
        ),
        (json!(runs[0]), json!(ready), json!("artifact_ready")),
        "{t}"
    );
    assert_eq!(t["artifact"]["headSha"], json!(HEAD), "{t}");
    assert_eq!(t["notice"]["readiness"], json!("ready"), "{t}");
    // With a threshold, run 1's quiet session is a blocker that --until complete was not told to wait for: exit 3.
    let (code, t) = until(&h, &["complete", "--no-progress-after", "1"]).await;
    assert_eq!(code, Some(3), "{t}");
    assert_eq!(
        (
            t["runId"].clone(),
            t["transitionId"].clone(),
            t["kind"].clone()
        ),
        (json!(runs[1]), json!(quiet), json!("no_progress")),
        "{t}"
    );
    assert_eq!(t["progress"]["eventId"], json!(quiet), "{t}");
    assert!(t["progress"]["ageS"].as_u64().unwrap() >= 60, "{t}");
    assert_eq!(t["notice"]["readiness"], json!("blocker"), "{t}");
    // Named, the same blocker exits 0.
    let (code, t) = until(&h, &["no_progress", "--no-progress-after", "1"]).await;
    assert_eq!(
        (code, t["transitionId"].clone()),
        (Some(0), json!(quiet)),
        "{t}"
    );
    // A reconnect (a new process) before the --ack replays the same transition.
    let (code, again) = until(&h, &["complete", "--no-progress-after", "1"]).await;
    assert_eq!(
        (code, again["transitionId"].clone()),
        (Some(3), json!(quiet)),
        "{again}"
    );
    // --ack takes the no_progress id; the next call goes on to the next transition. Run 0 completes meanwhile.
    let o = ack(&h, &runs[1], &quiet).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let done = complete(&fake, &runs[0]);
    let (code, t) = until(&h, &["complete", "--no-progress-after", "1"]).await;
    assert_eq!(
        (
            code,
            t["runId"].clone(),
            t["transitionId"].clone(),
            t["kind"].clone()
        ),
        (Some(0), json!(runs[0]), json!(done), json!("complete")),
        "{t}"
    );
    // One read lists every outstanding transition once, the doubled event once too, and none is lost.
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--once",
            "--json",
            "--no-progress-after",
            "1",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let ids: Vec<String> = json_lines(&o)
        .iter()
        .filter_map(|l| l["transition"]["transitionId"].as_str().map(str::to_string))
        .collect();
    assert_eq!(ids.iter().filter(|i| **i == ready).count(), 1, "{ids:?}");
    assert_eq!(ids.iter().filter(|i| **i == done).count(), 1, "{ids:?}");
    assert!(
        !ids.contains(&quiet),
        "the acknowledged one is left out: {ids:?}"
    );
    // Runs 2 and 3 are still active: nothing waited for the batch.
    let open = json_lines(&o)
        .iter()
        .find_map(|l| l["summary"]["open"].as_u64())
        .unwrap();
    assert_eq!(open, 3, "{}", said(&o));
    only_reads_and_acks(&fake, seen_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1350_no_threshold_means_no_no_progress_and_the_usage_errors_exit_2() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1350-usage");
    let run = start(&h, "Write one file", "s1").await;
    let quiet = progressed(&fake, &run);
    // A read without a threshold shows no no_progress transition.
    let o = ham(&h, &["watch", "--session", "s1", "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert!(
        json_lines(&o).iter().all(|l| l.get("transition").is_none()),
        "{}",
        said(&o)
    );
    // With one, a follow prints it once however many reads it makes.
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--once",
            "--no-progress-after",
            "1",
        ],
    )
    .await;
    let plain = text(&o.stdout);
    assert_eq!(
        plain.matches(&quiet).count(),
        2,
        "TRIGGER: the line names the id and its --ack: {plain}"
    );
    assert!(
        plain.contains("no_progress") && plain.contains("blocker"),
        "{plain}"
    );
    // --ack takes the run's progress event id, also without a threshold.
    let o = ack(&h, &run, &quiet).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    for args in [
        vec!["watch", "--session", "s1", "--until", "no_progress"],
        vec!["watch", "--session", "s1", "--until", "finished"],
        vec!["watch", "--session", "s1", "--until", "complete", "--once"],
        vec![
            "watch",
            "--session",
            "s1",
            "--until",
            "complete",
            "--oldest",
        ],
        vec![
            "watch",
            "--session",
            "s1",
            "--until",
            "complete",
            "--ack",
            &format!("{run}:{quiet}"),
        ],
        vec!["watch", "--session", "s1", "--no-progress-after", "0"],
    ] {
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", said(&o));
    }
}

/// A home whose config names two backends, `work` and `spare`, as `[[backend]]` tables.
fn two_backends(label: &str, work: &Fake, spare: &Fake) -> Home {
    let h = home::home(work, label);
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

/// Over two backends `--until` reads each on its own: a stored head on one and a quiet session on the other. The named kind exits 0 and
/// names its backend; the blocker that was not named exits 3 and names its backend; `--once` with the threshold lists both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1350_until_over_two_backends_names_the_backend_and_keeps_the_codes() {
    let work = Fake::start().await;
    let spare = Fake::start().await;
    let on_work = start(&home::home(&work, "i1350-w"), "Write file w", "s1").await;
    let on_spare = start(&home::home(&spare, "i1350-s"), "Write file s", "s1").await;
    let ready = stored(&work, &on_work);
    let quiet = progressed(&spare, &on_spare);
    let h = two_backends("i1350-two", &work, &spare);
    let (code, t) = until(&h, &["artifact_ready"]).await;
    assert_eq!(code, Some(0), "{t}");
    assert_eq!(
        (t["transitionId"].clone(), t["backend"].clone()),
        (json!(ready), json!("work")),
        "{t}"
    );
    let (code, t) = until(&h, &["complete", "--no-progress-after", "1"]).await;
    assert_eq!(code, Some(3), "{t}");
    assert_eq!(
        (
            t["transitionId"].clone(),
            t["backend"].clone(),
            t["kind"].clone()
        ),
        (json!(quiet), json!("spare"), json!("no_progress")),
        "{t}"
    );
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--once",
            "--json",
            "--no-progress-after",
            "1",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let ids: Vec<Value> = json_lines(&o)
        .iter()
        .filter_map(|l| l.get("transition").map(|t| t["transitionId"].clone()))
        .collect();
    assert_eq!(ids.len(), 2, "{}", said(&o));
    assert!(
        ids.contains(&json!(ready)) && ids.contains(&json!(quiet)),
        "{ids:?}"
    );
}

/// `--ack` takes the id of the newest event of the session only while it is the newest: once the session wrote another event, the id of the
/// first is no transition of the run, and the refusal is the one of every id that is none (exit 1, nothing recorded).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1350_an_ack_of_a_progress_event_the_session_moved_past_is_refused_before_any_post() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1350-moved");
    let run = start(&h, "Write one file", "s1").await;
    let first = progressed(&fake, &run);
    let second = progressed(&fake, &run);
    assert!(first < second);
    let before = fake.mem.posts(&format!("/v1/runs/{run}/watch/ack")).len();
    let o = ack(&h, &run, &first).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        text(&o.stderr).contains("is no transition of run"),
        "{}",
        said(&o)
    );
    assert_eq!(
        fake.mem.posts(&format!("/v1/runs/{run}/watch/ack")).len(),
        before
    );
    let o = ack(&h, &run, &second).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
}

/// A question is a blocker too: `--until artifact_ready` exits 3 with the `waiting` transition, so a coordinator that waits for heads is told
/// that a run needs an answer. Its id is the question's request id, and an `--ack` takes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1350_a_question_reaches_a_waiter_that_waits_for_something_else() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1350-question");
    let run = start(&h, "Write one file", "s1").await;
    let other = start(&h, "Write another file", "s1").await;
    let asked = fake.mem.needs_input(&run, "engine_stop");
    let (code, t) = until(&h, &["artifact_ready"]).await;
    assert_eq!(code, Some(3), "{t}");
    assert_eq!(
        (
            t["runId"].clone(),
            t["transitionId"].clone(),
            t["kind"].clone()
        ),
        (json!(run), json!(asked), json!("waiting")),
        "{t}"
    );
    assert_eq!(t["notice"]["readiness"], json!("blocker"), "{t}");
    // Naming the kind makes the same transition a wanted one: exit 0.
    let (code, t) = until(&h, &["artifact_ready,waiting"]).await;
    assert_eq!(
        (code, t["transitionId"].clone()),
        (Some(0), json!(asked)),
        "{t}"
    );
    let _ = other;
}

/// A transition of a kind the call did not name, that is no blocker, never ends the wait: with only `complete` named, a stored head leaves
/// the call waiting, and the run's completion, which comes later, ends it with exit 0. The wait is bounded by `--stale-after` here, so a
/// call that waits ends stale (exit 1) with no transition on its output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1350_a_stored_head_does_not_end_a_wait_for_complete() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1350-wait");
    let run = start(&h, "Write one file", "s1").await;
    let ready = stored(&fake, &run);
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--json",
            "--until",
            "complete",
            "--heartbeat",
            "1",
            "--stale-after",
            "3",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let lines = json_lines(&o);
    assert!(
        lines.iter().all(|l| l.get("transition").is_none()),
        "{}",
        said(&o)
    );
    assert!(
        lines.iter().any(|l| l.get("heartbeat").is_some()),
        "{}",
        said(&o)
    );
    let done = complete(&fake, &run);
    let (code, t) = until(&h, &["complete"]).await;
    assert_eq!(
        (code, t["transitionId"].clone(), t["kind"].clone()),
        (Some(0), json!(done), json!("complete")),
        "{t}"
    );
    // The stored head is still outstanding for a call that names it: nothing was acknowledged.
    let (code, t) = until(&h, &["artifact_ready"]).await;
    assert_eq!(
        (code, t["transitionId"].clone()),
        (Some(0), json!(ready)),
        "{t}"
    );
}

/// Review of issue 1350: the setting `run.watch_no_progress_after_minutes` feeds the threshold, and `--no-progress-after` wins over it.
/// Without either, `--until no_progress` is a usage error that names both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1350pfix_the_setting_feeds_the_threshold_and_the_switch_wins() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "d1350pfix-setting");
    let run = start(&h, "Write one file", "s1").await;
    let quiet = progressed(&fake, &run);
    let o = ham(&h, &["watch", "--session", "s1", "--until", "no_progress"]).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(
        text(&o.stderr).contains("no_progress needs a threshold: pass --no-progress-after <minutes> or set run.watch_no_progress_after_minutes"),
        "TRIGGER: {}",
        said(&o)
    );
    let cfg = h.config.join("ham/config.toml");
    let mut file = std::fs::read_to_string(&cfg).unwrap();
    file.push_str("configVersion = 1\n[run]\nwatch_no_progress_after_minutes = 1\n");
    std::fs::write(&cfg, file).unwrap();
    let (code, t) = until(&h, &["no_progress"]).await;
    assert_eq!(
        (code, t["transitionId"].clone()),
        (Some(0), json!(quiet)),
        "{t}"
    );
    // A fresh event of the session, ten minutes old: the setting (1 minute) reports it, and the switch wins over the setting (20 minutes: none).
    let fresh = progressed(&fake, &run);
    {
        let mut g = fake.mem.inner.lock().unwrap();
        let e = g.events.iter_mut().find(|e| e.event_id == fresh).unwrap();
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 600;
        e.ts = harness_protocol::common::rfc3339_of_unix(i64::try_from(at).unwrap());
    }
    let ids = |o: &Output| -> Vec<Value> {
        json_lines(o)
            .iter()
            .filter_map(|l| l.get("transition").map(|t| t["transitionId"].clone()))
            .collect()
    };
    let o = ham(&h, &["watch", "--session", "s1", "--once", "--json"]).await;
    assert_eq!(ids(&o), vec![json!(fresh)], "{}", said(&o));
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--once",
            "--json",
            "--no-progress-after",
            "20",
        ],
    )
    .await;
    assert!(ids(&o).is_empty(), "{}", said(&o));
    // --ack with the setting in the file is still an acknowledgment, not a refusal of a threshold beside --ack.
    let o = ack(&h, &run, &fresh).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
}
