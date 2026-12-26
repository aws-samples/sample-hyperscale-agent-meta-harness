//! Issue 1507: `ham say` to a run of several sessions, against the local `/v1` API with the real control-api handler and the real ledger. A
//! question that closed at the time limit of a session ends that session and not the run; between two sessions the words say what the
//! message waits for; a run whose last session makes only the test report says so when it refuses.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct_input::PROGRESS_INPUT_CLOSED;
use harness_protocol::envelope::EventType;
use home::{ham, home, new_run, text};
use message_ledger::{CloseReason, Ledger};
use serde_json::{Value, json};
use support::Fake;

async fn working(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    run
}

/// The service's word that session `n` ended for `reason`; `next` is the session that follows.
fn ended(fake: &Fake, run: &str, n: u32, reason: &str, next: Option<u32>) {
    let mut v = json!({"kind": "session-ended", "session": n, "decidedAt": "2026-12-23T10:00:00Z", "reason": reason,
        "then": if next.is_some() { "restart" } else { "end" }});
    if let Some(m) = next {
        v["nextSession"] = json!(m);
    }
    fake.mem.harness(run, EventType::RunWaiting, v);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1507_a_question_closed_at_a_sessions_time_limit_refuses_no_message_when_a_session_follows()
 {
    let fake = Fake::start().await;
    for (label, how, next, code) in [
        ("i1507-between", "deadline", Some(2), 0),
        ("i1507-last", "deadline", None, 1),
        ("i1507-finish", "finish", None, 1),
    ] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        let how = json!({"how": how});
        fake.mem.input_event(&run, PROGRESS_INPUT_CLOSED, &q, how);
        ended(&fake, &run, 1, "time-limit", next);
        let h = home(&fake, label);
        let o = ham(&h, &["say", &run, "also handle b = 0", "--next"]).await;
        assert_eq!(o.status.code(), Some(code), "{label}: {}", text(&o.stderr));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1507_between_two_sessions_the_words_say_that_the_message_waits_for_the_next_session() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1507-words").await;
    let ledger = Ledger::new(fake.mem.msgs.clone());
    let worker = "01M5G000000000000000000001";
    ledger.report_session(&run, worker, "s1", 1).await.unwrap();
    fake.mem.msgs.put_raw(
        json!({"PK": format!("RUN#{run}"), "SK": "META", "status": "active"})
            .as_object()
            .unwrap()
            .clone(),
    );
    ledger.next_session(&run, Some(worker)).await.unwrap();
    let h = home(&fake, "i1507-words");
    let o = ham(&h, &["say", &run, "also handle b = 0", "--next"]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(out.contains("waiting for the run's next session"), "{out}");
}

async fn refused(fake: &Fake, label: &str, tell: impl Fn(&Fake, &str)) -> String {
    let run = working(fake, label).await;
    let ledger = Ledger::new(fake.mem.msgs.clone());
    ledger.close(&run, CloseReason::Finalize).await.unwrap();
    tell(fake, &run);
    let o = ham(&home(fake, label), &["say", &run, "m", "--next"]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    assert!(err.contains("(run-sealed)"), "{err}");
    err
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1507_a_refusal_during_the_report_session_says_that_the_run_makes_its_test_report() {
    let fake = Fake::start().await;
    let report = |f: &Fake, run: &str| ended(f, run, 1, "engine-stop", Some(2));
    let words = refused(&fake, "i1507-report", report).await;
    assert!(words.contains("making its test report"), "{words}");
    // The report session was lost and another one makes the report.
    let again = |f: &Fake, run: &str| {
        ended(f, run, 1, "engine-stop", Some(2));
        let lost: Value = json!({"kind": "session-lost", "session": 2, "decidedAt": "2026-12-23T10:10:00Z",
            "cause": "no-heartbeat", "silenceS": 600, "lostInARow": 1, "then": "restart", "nextSession": 3});
        f.mem.harness(run, EventType::RunWaiting, lost);
    };
    let words = refused(&fake, "i1507-report-again", again).await;
    assert!(words.contains("making its test report"), "{words}");
    // What stays: a run that ends, and one whose report session is over, keep today's words.
    for (label, over) in [("i1507-ends", false), ("i1507-over", true)] {
        let end = move |f: &Fake, run: &str| {
            ended(f, run, 1, "engine-stop", over.then_some(2));
            if over {
                ended(f, run, 2, "test-report", None);
            }
        };
        let words = refused(&fake, label, end).await;
        assert!(
            words.contains("the run is ending and takes no more messages"),
            "{words}"
        );
        assert!(!words.contains("test report"), "{words}");
    }
}

/// A session's end sequence (the commit, the upload, the report) takes minutes, and the service tells how the session ended only after it.
/// In that time `ham` cannot know whether a session follows, so it sends the message and the service answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1507_while_a_session_ends_after_a_question_the_service_decides_about_the_message() {
    let fake = Fake::start().await;
    for (label, sealed) in [("i1507-ending", false), ("i1507-ending-last", true)] {
        let run = working(&fake, label).await;
        let started = json!({"turn": 1, "engine": "cline", "session": 1});
        fake.mem
            .agent(&run, "direct", EventType::TurnStarted, started);
        let q = fake.mem.needs_input(&run, "engine_stop");
        let how = json!({"how": "deadline"});
        fake.mem.input_event(&run, PROGRESS_INPUT_CLOSED, &q, how);
        if sealed {
            let ledger = Ledger::new(fake.mem.msgs.clone());
            ledger.close(&run, CloseReason::Finalize).await.unwrap();
        }
        let o = ham(&home(&fake, label), &["say", &run, "m", "--next"]).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(i32::from(sealed)), "{err}");
        assert_eq!(err.contains("(run-sealed)"), sealed, "{err}");
    }
}

/// `ham say --now` in the gap: the line, and `ham say --status` later, say that the message keeps its wish to interrupt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1507_a_now_message_in_the_gap_says_that_it_goes_out_first_or_interrupts() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1507-now").await;
    let ledger = Ledger::new(fake.mem.msgs.clone());
    let worker = "01M5G000000000000000000001";
    ledger.report_session(&run, worker, "s1", 1).await.unwrap();
    fake.mem.msgs.put_raw(
        json!({"PK": format!("RUN#{run}"), "SK": "META", "status": "active"})
            .as_object()
            .unwrap()
            .clone(),
    );
    ledger.next_session(&run, Some(worker)).await.unwrap();
    let h = home(&fake, "i1507-now");
    let o = ham(&h, &["say", &run, "wrong branch, stop", "--now"]).await;
    let said = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let status = text(&ham(&h, &["say", &run, "--status"]).await.stdout);
    for out in [said, status] {
        assert!(out.contains("waiting for the run's next session"), "{out}");
        assert!(out.contains("sent to interrupt"), "{out}");
    }
}

/// The service could not open the run to messages when its session started: `ham say` passes on what the service says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1507_a_refusal_after_a_start_that_did_not_reach_the_ledger_is_not_called_the_end_of_the_run()
 {
    let fake = Fake::start().await;
    let shut = |f: &Fake, run: &str| {
        let v =
            json!({"kind": "messages-closed", "session": 2, "decidedAt": "2026-12-23T10:00:00Z"});
        f.mem.harness(run, EventType::RunWaiting, v);
    };
    let words = refused(&fake, "i1507-shut", shut).await;
    assert!(words.contains("next session starts"), "{words}");
    assert!(!words.contains("the run is ending"), "{words}");
}

/// Issue 1375: a `finish` the service accepted and no session has taken ends the run, so `ham say --next` sends nothing. After its session was
/// lost the finish reaches nobody: a message goes to the session that follows, and is refused where none does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_an_untaken_finish_refuses_a_message_until_its_session_is_lost() {
    let fake = Fake::start().await;
    for (label, then, code) in [
        ("i1375-finish-waits", None, 1),
        ("i1375-finish-restart", Some("restart"), 0),
        ("i1375-finish-end", Some("end"), 1),
    ] {
        let run = working(&fake, label).await;
        let q = fake
            .mem
            .needs_input_with(&run, "engine_stop", |p| p.reports_taken = Some(true));
        let accepted = json!({"kind": "answer-accepted", "requestId": q, "action": "finish", "acceptedAt": "2026-12-23T10:00:00Z"});
        fake.mem.harness(&run, EventType::RunWaiting, accepted);
        if let Some(then) = then {
            let mut lost = json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-12-23T10:10:00Z",
                "cause": "no-heartbeat", "silenceS": 600, "lostInARow": 1, "then": then});
            if then == "restart" {
                lost["nextSession"] = json!(2);
            }
            fake.mem.harness(&run, EventType::RunWaiting, lost);
        }
        let h = home(&fake, label);
        let o = ham(&h, &["say", &run, "also handle b = 0", "--next"]).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(code), "{label}: {err}");
        if code == 1 {
            assert!(err.contains("takes no further turn"), "{label}: {err}");
        }
        let sent = fake.mem.posts(&format!("/v1/runs/{run}/messages")).len();
        assert_eq!(sent, usize::from(code == 0), "{label}");
    }
}

/// Issue 1375: the session took the `finish` and was lost in its end sequence. The session that follows works and takes messages; a cancel
/// leaves none to follow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_message_goes_to_the_session_after_a_lost_finish() {
    let fake = Fake::start().await;
    for (label, started, cancelled, code) in [
        ("i1375-lost-finish", false, false, 0),
        ("i1375-lost-finish-on", true, false, 0),
        ("i1375-lost-finish-cancel", false, true, 1),
    ] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        fake.mem
            .input_event(&run, PROGRESS_INPUT_CLOSED, &q, json!({"how": "finish"}));
        fake.mem.harness(
            &run,
            EventType::RunWaiting,
            json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-12-23T10:10:00Z", "cause": "no-heartbeat",
                   "silenceS": 600, "lostInARow": 1, "then": "restart", "nextSession": 2}),
        );
        if started {
            fake.mem.agent(
                &run,
                "direct",
                EventType::TurnStarted,
                json!({"turn": 1, "engine": "cline", "session": 2}),
            );
        }
        if cancelled {
            fake.mem.harness(
                &run,
                EventType::RunWaiting,
                json!({"kind": "cancel-recorded", "requestedAt": "2026-12-23T10:11:00Z", "sessionLive": false}),
            );
        }
        let h = home(&fake, label);
        let o = ham(&h, &["say", &run, "also handle b = 0", "--next"]).await;
        assert_eq!(o.status.code(), Some(code), "{label}: {}", text(&o.stderr));
    }
}

/// Issue 1375: a plain `ham say` to a run that makes its test report names no switch: the service refuses a message then too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_plain_say_during_the_test_report_names_no_switch() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1375-report-say").await;
    let record = std::fs::read_to_string(format!(
        "{}/../ham-core/tests/fixtures/capability/first-engine.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    fake.mem.agent(
        &run,
        "direct",
        EventType::SessionCapabilities,
        serde_json::from_str(&record).unwrap(),
    );
    let h = home(&fake, "i1375-report-say");
    let o = ham(&h, &["say", &run, "hello"]).await;
    assert!(
        text(&o.stderr).contains("--next"),
        "TRIGGER ABSENT: {}",
        text(&o.stderr)
    );
    ended(&fake, &run, 1, "engine-stop", Some(2));
    let o = ham(&h, &["say", &run, "hello"]).await;
    let err = text(&o.stderr);
    assert!(err.contains("making its test report"), "{err}");
    assert!(!err.contains("--next"), "{err}");
}

/// Issue 1375: a run that was finished and makes its test report refuses a message in those words here too, as the box does. A report session
/// the service could not start for the run's older worker makes no report, and no command says that it does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_the_test_report_reads_the_same_for_a_message_and_an_answer() {
    let fake = Fake::start().await;
    for (label, refused) in [("i1375-report-on", false), ("i1375-report-off", true)] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        fake.mem
            .input_event(&run, PROGRESS_INPUT_CLOSED, &q, json!({"how": "finish"}));
        ended(&fake, &run, 1, "engine-stop", Some(2));
        if refused {
            let words = json!({"kind": "older-worker", "session": 2, "text": "This run's worker is older than the stage."});
            fake.mem.harness(&run, EventType::RunWaiting, words);
        }
        let h = home(&fake, label);
        for args in [
            vec!["say", run.as_str(), "m", "--next"],
            vec!["finish", run.as_str()],
        ] {
            let o = ham(&h, &args).await;
            let err = text(&o.stderr);
            assert_eq!(o.status.code(), Some(1), "{label} {args:?}: {err}");
            assert_eq!(
                err.contains("making its test report"),
                !refused,
                "{label} {args:?}: {err}"
            );
        }
        // What became of the last question is said beside it.
        let o = ham(&h, &["finish", &run]).await;
        let err = text(&o.stderr);
        assert!(
            err.contains("Its last question was answered with finish"),
            "{label}: {err}"
        );
    }
}
