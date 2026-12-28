//! Issue 1375, points 3, 4, 5 and 7, at the client: `ham say`, `ham say --status`, `ham finish`, `ham watch` and `ham runs` read one state of
//! an answer and use the same words. The binary runs against the local `/v1` API, which runs the real control-api handler; the service's
//! word that it accepted the answer (`answer-accepted`) and the worker's that it took it (`answerTaken`) are the events the real ones write.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::envelope::EventType;
use home::{ham, home, json_lines, new_run, text};
use serde_json::{Value, json};
use support::Fake;

const WAITING: &str = "waiting for the session to take it";
const REACHED_NONE: &str = "your answer reached no session";

/// A run whose live session asked one question; `reports`: its worker reports the taking of an answer.
async fn asked(fake: &Fake, label: &str, reports: bool) -> (String, String) {
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    let q = fake.mem.needs_input_with(&run, "engine_stop", |p| {
        p.reports_taken = reports.then_some(true);
    });
    (run, q)
}

/// The service's word that it accepted a message as the answer to `q`.
fn accepted(fake: &Fake, run: &str, q: &str) {
    fake.mem.harness(
        run,
        EventType::RunWaiting,
        json!({"kind": "answer-accepted", "requestId": q, "action": "continue_with_prompt", "acceptedAt": "2026-10-15T13:42:00Z"}),
    );
}

/// The worker's word that it took the answer to `q`.
fn taken(fake: &Fake, run: &str, q: &str) {
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "answerTaken": {"requestId": q, "action": "continue_with_prompt", "takenAt": "2026-10-15T13:42:02Z"}}),
    );
}

/// `run.input` of `ham watch --once --json`.
async fn input(h: &home::Home, run: &str) -> Value {
    let o = ham(h, &["watch", run, "--once", "--json"]).await;
    json_lines(&o).last().unwrap()["run"]["input"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_every_command_says_that_an_answer_waits() {
    let fake = Fake::start().await;
    let (run, q) = asked(&fake, "i1375-waits", true).await;
    let h = home(&fake, "i1375-waits");
    accepted(&fake, &run, &q);

    let v = input(&h, &run).await;
    assert!(v["open"].is_null(), "{v}");
    assert_eq!(v["history"][0]["requestId"], json!(q), "{v}");
    assert_eq!(
        v["history"][0]["answer"],
        json!({"action": "continue_with_prompt", "at": "2026-10-15T13:42:00Z", "state": "waiting"}),
        "{v}"
    );

    let o = ham(&h, &["watch", &run, "--once"]).await;
    assert!(text(&o.stdout).contains(WAITING), "{}", text(&o.stdout));
    assert!(
        !text(&o.stdout).contains("needs input"),
        "{}",
        text(&o.stdout)
    );

    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(o.status.code(), Some(0));
    let out = text(&o.stdout);
    assert!(out.contains(WAITING) && out.contains(&run), "{out}");
    assert!(!out.contains("has no message"), "{out}");
    let o = ham(&h, &["say", &run, "--status", "--json"]).await;
    let line = &json_lines(&o)[0];
    assert_eq!(line["requestId"], json!(q), "{line}");
    assert_eq!(line["answer"]["state"], "waiting", "{line}");
    assert!(line["status"].as_str().unwrap().contains(WAITING), "{line}");

    let o = ham(&h, &["finish", &run]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    assert!(err.contains(WAITING), "{err}");
    assert!(!err.contains("already answered"), "{err}");
    assert!(fake.mem.controls_of(&run).is_empty(), "nothing is sent");

    let o = ham(&h, &["runs"]).await;
    let out = text(&o.stdout);
    let row = out.lines().find(|l| l.contains(&run)).unwrap();
    assert!(row.contains(WAITING), "{row}");
    assert!(!row.contains("needs input"), "{row}");
    let o = ham(&h, &["runs", "--json"]).await;
    let page: Value = serde_json::from_str(&text(&o.stdout)).unwrap();
    let row = page["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["runId"] == json!(run))
        .unwrap();
    assert_eq!(row["answeredInput"]["state"], "waiting", "{row}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_every_command_says_that_the_session_took_it() {
    let fake = Fake::start().await;
    let (run, q) = asked(&fake, "i1375-taken", true).await;
    let h = home(&fake, "i1375-taken");
    accepted(&fake, &run, &q);
    taken(&fake, &run, &q);
    let v = input(&h, &run).await;
    assert_eq!(v["history"][0]["answer"]["state"], "taken", "{v}");
    for args in [
        vec!["watch", run.as_str(), "--once"],
        vec!["say", run.as_str(), "--status"],
        vec!["finish", run.as_str()],
        vec!["runs"],
    ] {
        let o = ham(&h, &args).await;
        let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
        assert!(all.contains("the session took it"), "{args:?}: {all}");
        assert!(!all.contains(WAITING), "{args:?}: {all}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_an_answer_no_session_took_says_so_when_the_run_ends() {
    let fake = Fake::start().await;
    let (run, q) = asked(&fake, "i1375-none", true).await;
    let h = home(&fake, "i1375-none");
    accepted(&fake, &run, &q);
    fake.mem.block_direct_run(&run, "no session answered", None);
    let v = input(&h, &run).await;
    assert_eq!(v["history"][0]["how"], "ended", "{v}");
    assert_eq!(v["history"][0]["answer"]["state"], "not-taken", "{v}");
    for args in [
        vec!["say", run.as_str(), "--status"],
        vec!["finish", run.as_str()],
        vec!["watch", run.as_str()],
    ] {
        let o = ham(&h, &args).await;
        let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
        assert!(all.contains(REACHED_NONE), "{args:?}: {all}");
    }
}

/// The whole path: `ham say` is accepted, no session takes the answer, and the command says what the service knows. The same answer again is
/// one answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_ham_say_says_that_its_answer_waits() {
    let fake = Fake::start().await;
    let (run, q) = asked(&fake, "i1375-say", true).await;
    let h = home(&fake, "i1375-say");
    let o = ham(&h, &["say", &run, "poll the log"]).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains(WAITING), "{err}");
    assert!(!err.contains("may have ended"), "{err}");
    assert_eq!(fake.mem.controls_of(&run).len(), 1);
    let v = input(&h, &run).await;
    assert_eq!(v["history"][0]["requestId"], json!(q), "{v}");
    assert_eq!(v["history"][0]["answer"]["state"], "waiting", "{v}");
    assert_eq!(v["history"].as_array().unwrap().len(), 1, "{v}");
    let o = ham(&h, &["say", &run, "poll the log"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains(WAITING), "{}", text(&o.stderr));
    assert_eq!(fake.mem.controls_of(&run).len(), 1, "one answer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_refused_answer_names_the_way_on() {
    let fake = Fake::start().await;
    let (run, _) = asked(&fake, "i1375-gone", true).await;
    let h = home(&fake, "i1375-gone");
    fake.mem.harness(
        &run,
        EventType::RunWaiting,
        json!({"kind": "session-ended", "session": 1, "decidedAt": "2026-10-15T13:52:00Z", "reason": "run-time", "then": "end"}),
    );
    let o = ham(&h, &["say", &run, "poll the log"]).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    for w in [
        "no new one is planned",
        "ends by itself",
        "saved copy",
        "ham continue",
    ] {
        assert!(err.contains(w), "{w:?} missing: {err}");
    }
    // A cancel of a run that ends by itself would only label it as stopped by its user.
    assert!(!err.contains("ham cancel"), "{err}");
    assert!(fake.mem.controls_of(&run).is_empty(), "nothing is stored");
}

/// A worker of an earlier release: the service says that it accepted the answer, the worker never says that it took it. The state stays
/// `answered` with the words of today, before and after the run ends, and no command claims that the answer was not taken.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_an_older_workers_stream_keeps_todays_words() {
    let fake = Fake::start().await;
    let (run, q) = asked(&fake, "i1375-older", false).await;
    let h = home(&fake, "i1375-older");
    accepted(&fake, &run, &q);
    for ended in [false, true] {
        if ended {
            fake.mem.block_direct_run(&run, "the run ended", None);
        }
        let v = input(&h, &run).await;
        assert_eq!(v["history"][0]["answer"]["state"], "answered", "{v}");
        for args in [
            vec!["watch", run.as_str(), "--once"],
            vec!["say", run.as_str(), "--status"],
            vec!["finish", run.as_str()],
        ] {
            let o = ham(&h, &args).await;
            let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
            assert!(
                !all.contains(WAITING) && !all.contains(REACHED_NONE),
                "{args:?}: {all}"
            );
        }
        let o = ham(&h, &["finish", &run]).await;
        let words = if ended {
            "Its last question was closed when the run ended."
        } else {
            "Its last question was answered with a message."
        };
        assert!(text(&o.stderr).contains(words), "{}", text(&o.stderr));
    }
}

/// The worker's events answer was lost on its way: the service handed the answer out and no session has it. The same answer again is queued
/// again (the service's re-arm); another answer is refused, and says that the first one waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_the_same_answer_again_reaches_the_service_while_it_waits() {
    let fake = Fake::start().await;
    let (run, _) = asked(&fake, "i1375-again", true).await;
    let h = home(&fake, "i1375-again");
    let say = ["say", run.as_str(), "poll the log", "--no-wait"];
    assert_eq!(ham(&h, &say).await.status.code(), Some(0));
    fake.mem.inner.lock().unwrap().controls[0].delivered_at = Some("2026-10-15T13:42:00Z".into());
    let o = ham(&h, &say).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let controls = fake.mem.controls_of(&run);
    assert_eq!(controls.len(), 1, "one answer");
    assert_eq!(controls[0].delivered_at, None, "queued again");
    let o = ham(&h, &["say", &run, "something else", "--no-wait"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains(WAITING), "{}", text(&o.stderr));
    assert_eq!(fake.mem.controls_of(&run).len(), 1);
}

/// `ham say --status` whose read of the run's events fails cannot say that the user said nothing: the answers are in the events.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_status_that_cannot_read_the_answers_says_so() {
    let fake = Fake::start().await;
    let (run, q) = asked(&fake, "i1375-unread", true).await;
    let h = home(&fake, "i1375-unread");
    accepted(&fake, &run, &q);
    fake.faults
        .events_503
        .store(10_000, std::sync::atomic::Ordering::SeqCst);
    for json in [false, true] {
        let mut args = vec!["say", run.as_str(), "--status"];
        args.extend(json.then_some("--json"));
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", text(&o.stdout));
        let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
        assert!(!all.contains("has no message"), "{args:?}: {all}");
        assert!(!all.contains("\"messages\":[]"), "{args:?}: {all}");
        assert!(all.contains("answers"), "{args:?}: {all}");
    }
}

/// Issue 1538: the service refused an answer that came after the window and stores nothing of it. `ham say --status` said "has no message";
/// it says how the question closed, that the service holds no answer, and where the run's events are.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1538_a_status_after_a_refused_answer_says_that_the_service_holds_none() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1538-refused").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    let q = fake.mem.needs_input_with(&run, "engine_stop", |p| {
        p.expires_at = Some("2026-10-15T13:42:00Z".into());
    });
    let h = home(&fake, "i1538-refused");
    let o = ham(&h, &["say", &run, "poll the log", "--no-wait"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    assert!(
        text(&o.stderr).contains("the answer window closed at"),
        "{}",
        text(&o.stderr)
    );
    assert!(fake.mem.controls_of(&run).is_empty(), "nothing is stored");
    fake.mem
        .input_event(&run, "input-closed", &q, json!({"how": "expired"}));

    let words = format!(
        "closed when nobody answered in time; the run's events hold no answer to it and the service keeps none it refused; see ham watch {run} --events"
    );
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout).trim(),
        format!("question 1 of run {run} was {words}")
    );
    let o = ham(&h, &["say", &run, "--status", "--json"]).await;
    assert_eq!(
        json_lines(&o),
        vec![
            json!({"runId": run, "requestId": q, "n": 1, "answer": null, "how": "expired", "status": words})
        ]
    );
}

/// The window has passed and no event closed the question yet, as when its session died: the status names the question all the same and says
/// that its time is over, as every answer is refused. Inside its window the question is still open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1538_a_status_names_a_question_past_its_window_that_nothing_closed() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1538-unclosed").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    let q = fake.mem.needs_input_with(&run, "engine_stop", |p| {
        p.expires_at = Some("2026-10-15T13:42:00Z".into());
    });
    let h = home(&fake, "i1538-unclosed");
    let o = ham(&h, &["say", &run, "poll the log", "--no-wait"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    let words = format!(
        "open, but its time is over; the run's events hold no answer to it and the service keeps none it refused; see ham watch {run} --events"
    );
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(
        text(&o.stdout).trim(),
        format!("question 1 of run {run} was {words}")
    );
    let o = ham(&h, &["say", &run, "--status", "--json"]).await;
    assert_eq!(
        json_lines(&o),
        vec![json!({"runId": run, "requestId": q, "n": 1, "answer": null, "status": words})]
    );
    let run = new_run(&fake, "i1538-in-time").await;
    fake.mem.needs_input_with(&run, "engine_stop", |_| {});
    let o = ham(&h, &["say", &run, "--status"]).await;
    let said = format!("question 1 of run {run} was still open; ");
    assert!(text(&o.stdout).starts_with(&said), "{}", text(&o.stdout));
}

/// The outage notice asks nothing, so its close is no question without an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1538_a_closed_outage_notice_is_no_question_of_the_status() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1538-outage").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    let q = fake.mem.needs_input_with(&run, "provider_outage", |p| {
        p.blocking = false;
        p.options = vec![];
    });
    fake.mem
        .input_event(&run, "input-closed", &q, json!({"how": "recovered"}));
    let h = home(&fake, "i1538-outage");
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(text(&o.stdout).trim(), format!("run {run} has no message"));
}

/// The service's word that session 1 was lost: a new session follows, or the run ends with it.
fn lost(fake: &Fake, run: &str, then: &str) {
    let mut v = json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-10-15T13:52:00Z", "cause": "no-heartbeat",
        "silenceS": 600, "lostInARow": 1, "then": then});
    if then == "restart" {
        v["nextSession"] = json!(2);
        v["from"] = json!("start");
    }
    fake.mem.harness(run, EventType::RunWaiting, v);
}

/// The run screen of the terminal app over the run's own events, as one line of words without borders.
pub(crate) fn app_words(fake: &Fake, run: &str) -> String {
    let events: Vec<_> = fake
        .mem
        .inner
        .lock()
        .unwrap()
        .events
        .iter()
        .filter(|e| e.run_id == run)
        .cloned()
        .collect();
    let mut app = ham::tui::App::new_direct("n".into(), None, ham::tui::DirectSettings::default());
    app.set_now(harness_protocol::common::parse_utc_unix("2026-10-15T13:53:00Z").unwrap());
    app.open_run(run);
    app.update(crate::i1375_answer_screen::pages(events));
    crate::i1375_answer_screen::screen(&app)
        .replace(['\u{2502}', '\u{2503}'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The session that asked is lost before it used the answer. `ham say --status`, `ham watch`, `ham finish` and the terminal app say one
/// sentence about it, whether the session had taken the answer or not, and it says what follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_after_a_lost_session_every_reader_tells_one_story() {
    let fake = Fake::start().await;
    for (then, took) in [
        ("restart", false),
        ("restart", true),
        ("end", false),
        ("end", true),
    ] {
        let label = format!("i1375-lost-{then}-{took}");
        let (run, q) = asked(&fake, &label, true).await;
        let h = home(&fake, &label);
        accepted(&fake, &run, &q);
        if took {
            taken(&fake, &run, &q);
        }
        lost(&fake, &run, then);

        let o = ham(&h, &["say", &run, "--status", "--json"]).await;
        let line = &json_lines(&o)[0];
        let story = line["status"].as_str().unwrap().to_string();
        assert!(
            story.contains("its session was lost before it used your answer"),
            "{label}: {story}"
        );
        assert_eq!(
            story.contains("a new session asks again when it needs one"),
            then == "restart",
            "{label}: {story}"
        );
        assert_eq!(
            story.contains("the run ends"),
            then == "end",
            "{label}: {story}"
        );
        assert_eq!(line["how"], "session-lost", "{label}: {line}");
        assert_eq!(line["then"], then, "{label}: {line}");
        let row = &input(&h, &run).await["history"][0];
        assert_eq!(row["then"], then, "{label}: {row}");
        assert_eq!(row["status"], json!(story), "{label}: {row}");

        for args in [
            vec!["say", run.as_str(), "--status"],
            vec!["watch", run.as_str(), "--once"],
            vec!["finish", run.as_str()],
        ] {
            let o = ham(&h, &args).await;
            let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
            assert!(all.contains(&story), "{label} {args:?}: {all}");
            for old in [WAITING, "the session took it"] {
                assert!(!all.contains(old), "{label} {args:?}: {all}");
            }
        }
        let app = app_words(&fake, &run);
        assert!(app.contains(&story), "{label}: {app}");
        assert!(!app.contains(WAITING), "{label}: {app}");
    }
}

/// A question nobody had answered: the words of its close promise a new session only where one follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_lost_question_without_an_answer_promises_no_session_that_does_not_come() {
    let fake = Fake::start().await;
    for then in ["restart", "end"] {
        let label = format!("i1375-open-{then}");
        let (run, _) = asked(&fake, &label, true).await;
        let h = home(&fake, &label);
        lost(&fake, &run, then);
        let o = ham(&h, &["finish", &run]).await;
        let err = text(&o.stderr);
        assert!(err.contains("closed when its session was lost"), "{err}");
        assert_eq!(err.contains("asks again"), then == "restart", "{err}");
    }
}

/// The run's last session makes only the test report: it asks nothing and takes no answer, and `ham finish` says that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_the_report_session_takes_no_answer_and_the_client_says_so() {
    let fake = Fake::start().await;
    let (run, _) = asked(&fake, "i1375-report", true).await;
    let h = home(&fake, "i1375-report");
    fake.mem.harness(
        &run,
        EventType::RunWaiting,
        json!({"kind": "session-ended", "session": 1, "decidedAt": "2026-10-15T13:52:00Z", "reason": "engine-stop",
               "then": "restart", "nextSession": 2}),
    );
    for started in [false, true] {
        if started {
            fake.mem.agent(
                &run,
                "direct",
                EventType::TurnStarted,
                json!({"turn": 1, "engine": "cline", "session": 2}),
            );
        }
        let o = ham(&h, &["finish", &run]).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(1), "{err}");
        assert!(err.contains("making its test report"), "{started}: {err}");
        assert!(!err.contains("asks again"), "{started}: {err}");
    }
}

/// A question the worker closed for another reason while its answer waited: no reader says that the answer still waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_an_answer_to_a_question_that_closed_does_not_wait() {
    let fake = Fake::start().await;
    let (run, q) = asked(&fake, "i1375-closed", true).await;
    let h = home(&fake, "i1375-closed");
    accepted(&fake, &run, &q);
    fake.mem
        .input_event(&run, "input-closed", &q, json!({"how": "deadline"}));
    for args in [
        vec!["say", run.as_str(), "--status"],
        vec!["finish", run.as_str()],
    ] {
        let o = ham(&h, &args).await;
        let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
        assert!(
            all.contains("closed at the run's time limit; your answer was not used"),
            "{args:?}: {all}"
        );
        assert!(!all.contains(WAITING), "{args:?}: {all}");
    }
}
