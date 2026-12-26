//! Issues 1375, 1507 and 1339 together: in every state of a run, `ham say`, `ham say --status`, `ham watch`, `ham watch --json`,
//! `ham finish` and the message box of the terminal app tell one story. The binary runs against the local `/v1` API with the real
//! control-api handler and the real ledger; the events are the ones run-session, control-api and agentd write.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::DirectOutcome;
use harness_protocol::direct_input::{PROGRESS_INPUT_CLOSED, PROGRESS_INPUT_RECEIVED};
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalPhase;
use home::{ham, home, json_lines, new_run, text};
use message_ledger::{CloseReason, Ledger};
use serde_json::{Value, json};
use support::Fake;

const AT: &str = "2026-10-15T13:52:00Z";
const SAY: &str = "continue_with_prompt";

/// A run whose live session takes messages.
async fn working(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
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
    started(fake, &run, 1);
    run
}

fn word(fake: &Fake, run: &str, v: Value) {
    fake.mem.harness(run, EventType::RunWaiting, v);
}

/// Session `n` works: its Agent item and its first event.
fn started(fake: &Fake, run: &str, n: u32) {
    let v = json!({"turn": 1, "engine": "cline", "session": n});
    fake.mem.agent(run, "direct", EventType::TurnStarted, v);
    let mut g = fake.mem.inner.lock().unwrap();
    for a in g.agent_items.iter_mut().filter(|a| a.run_id == run) {
        a.session_generation = Some(n);
    }
}

fn accepted(fake: &Fake, run: &str, q: &str, action: &str) {
    let v = json!({"kind": "answer-accepted", "requestId": q, "action": action, "acceptedAt": AT});
    word(fake, run, v);
}

fn taken(fake: &Fake, run: &str, q: &str, action: &str) {
    let v = json!({"turn": 1, "answerTaken": {"requestId": q, "action": action, "takenAt": AT}});
    fake.mem.agent(run, "direct", EventType::TurnProgress, v);
}

fn then(next: Option<u32>) -> &'static str {
    if next.is_some() { "restart" } else { "end" }
}

/// The service's word that session `n` was lost; `next` is the session that follows.
fn lost(fake: &Fake, run: &str, n: u32, next: Option<u32>) {
    let v = json!({"kind": "session-lost", "session": n, "decidedAt": AT, "cause": "no-heartbeat", "silenceS": 600,
        "lostInARow": 1, "then": then(next), "nextSession": next, "from": next.map(|_| "start")});
    word(fake, run, v);
}

/// The service's word that session `n` ended for `reason`.
fn ended(fake: &Fake, run: &str, n: u32, reason: &str, next: Option<u32>) {
    let v = json!({"kind": "session-ended", "session": n, "decidedAt": AT, "reason": reason,
        "then": then(next), "nextSession": next});
    word(fake, run, v);
}

/// `plan-delivery`: the run delivers what it has.
fn delivers(fake: &Fake, run: &str) {
    let v = json!({"status": "active", "phase": "delivering"});
    fake.mem.harness(run, EventType::GoalStatus, v);
    let mut g = fake.mem.inner.lock().unwrap();
    g.runs.get_mut(run).unwrap().phase = GoalPhase::Delivering;
}

fn cancelled(fake: &Fake, run: &str) {
    let v = json!({"kind": "cancel-recorded", "requestedAt": AT, "sessionLive": true});
    word(fake, run, v);
}

async fn close(fake: &Fake, run: &str) {
    let ledger = Ledger::new(fake.mem.msgs.clone());
    ledger.close(run, CloseReason::Finalize).await.unwrap();
}

/// What each surface says of a run.
#[derive(Debug)]
struct Views {
    next: String,
    status: String,
    watch: String,
    json: Value,
    finish: String,
    app: String,
}

async fn views(fake: &Fake, label: &str, run: &str) -> Views {
    let h = home(fake, label);
    let all = |o: std::process::Output| format!("{}{}", text(&o.stdout), text(&o.stderr));
    let json = ham(&h, &["watch", run, "--once", "--json"]).await;
    Views {
        json: json_lines(&json).last().unwrap()["run"].clone(),
        watch: all(ham(&h, &["watch", run, "--once"]).await),
        status: all(ham(&h, &["say", run, "--status"]).await),
        app: crate::i1375_answer_words::app_words(fake, run),
        next: all(ham(&h, &["say", run, "m", "--next"]).await),
        finish: all(ham(&h, &["finish", run, "--no-wait"]).await),
    }
}

/// Each text holds every word of `says` and none of `never`.
fn tell(label: &str, texts: &[(&str, &str)], says: &[&str], never: &[&str]) {
    for (view, t) in texts {
        for w in says {
            assert!(t.contains(w), "{label}, {view}: {w:?} missing: {t}");
        }
        for w in never {
            assert!(!t.contains(w), "{label}, {view}: {w:?}: {t}");
        }
    }
}

/// The app's words from the status row on: what is true now. The notices of the conversation above it are dated and stay as they were said.
fn now_words(app: &str) -> &str {
    &app[app.find("status active").unwrap()..]
}

const WAITS: &str = "waiting for the session to take it";
const AGAIN: &str = "a new session asks again";
const ENDING: &str = "the run is ending and takes no more messages";
const REPORT: &str = "making its test report";

/// A session ended, with no session after it or with the next one started, and the log holds no close of its question. No view says that the question still waits for an answer, or that the answer
/// waits for that session; each says what follows, and `ham watch --json` gives the same words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_after_the_end_of_a_session_no_view_waits_for_its_question() {
    let fake = Fake::start().await;
    for (label, reason, next, answered) in [
        ("story-end-open", "run-time", None, false),
        ("story-end-stored", "run-time", None, true),
        ("story-hand-over-open", "time-limit", Some(2), false),
        ("story-hand-over-stored", "time-limit", Some(2), true),
    ] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        if answered {
            accepted(&fake, &run, &q, SAY);
        }
        ended(&fake, &run, 1, reason, next);
        if let Some(n) = next {
            started(&fake, &run, n);
        }
        let v = views(&fake, label, &run).await;
        let input = &v.json["input"];
        assert!(input["open"].is_null(), "{label}: {input}");
        let last = &input["history"][0];
        assert_eq!(last["how"], "session-ended", "{label}: {last}");
        assert_eq!(last["then"], then(next), "{label}: {last}");
        let all = [
            ("say --next", v.next.as_str()),
            ("say --status", &v.status),
            ("watch", &v.watch),
            ("finish", &v.finish),
            ("app", &v.app),
        ];
        tell(
            label,
            &all,
            &[],
            &[
                WAITS,
                "needs input",
                "needs you ·",
                "is waiting for your answer",
            ],
        );
        let follows = if next.is_some() {
            AGAIN
        } else {
            "the run ends"
        };
        let story = ["closed when its session ended", follows];
        tell(label, &all[3..4], &story, &[]);
        if answered {
            assert_eq!(last["answer"]["state"], "not-taken", "{label}: {last}");
            let words = last["status"].as_str().unwrap();
            tell(label, &[("json", words)], &story, &[]);
            let same = [all[1], all[2], all[3], all[4]];
            tell(label, &same, &[words, "your answer was not used"], &[]);
        }
        let message = if next.is_some() {
            "is pending: waiting for Cline to finish its turn"
        } else {
            "takes no further turn"
        };
        tell(label, &all[..1], &[message], &[]);
    }
}

/// The session that was to follow a lost one was refused before it started, and the run delivers: no view waits for that session or says
/// that it asks again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_after_a_refused_start_no_view_promises_a_new_session() {
    let fake = Fake::start().await;
    for (label, answered) in [
        ("story-refused-open", false),
        ("story-refused-stored", true),
    ] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        if answered {
            accepted(&fake, &run, &q, SAY);
        }
        lost(&fake, &run, 1, Some(2));
        close(&fake, &run).await;
        delivers(&fake, &run);
        let v = views(&fake, label, &run).await;
        let last = &v.json["input"]["history"][0];
        assert_eq!(
            (&last["how"], &last["then"]),
            (&json!("session-lost"), &json!("end")),
            "{label}: {last}"
        );
        let all = [
            ("say --next", v.next.as_str()),
            ("say --status", &v.status),
            ("watch", &v.watch),
            ("finish", &v.finish),
            ("app", now_words(&v.app)),
        ];
        tell(
            label,
            &all,
            &[],
            &["asks again", "waiting for session 2", "Session 2 starts"],
        );
        tell(label, &[all[0], all[3]], &["the run ends"], &[]);
        tell(
            label,
            &all[3..4],
            &["no new one is planned", "ends by itself"],
            &[],
        );
        tell(
            label,
            &all[4..],
            &[
                "Session 1 was lost",
                "No new session starts, so the run ends.",
            ],
            &[],
        );
        if answered {
            tell(
                label,
                &[all[1], all[2], all[4]],
                &[last["status"].as_str().unwrap()],
                &[],
            );
        }
    }
}

/// Issue 1339: the report goes on over several sessions. In each of them, and between them, a message and an answer hear the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_every_report_session_is_told_as_the_test_report() {
    let fake = Fake::start().await;
    for (label, sessions, over) in [
        ("story-report-1", 2, false),
        ("story-report-2", 3, false),
        ("story-report-3", 4, false),
        ("story-report-over", 3, true),
    ] {
        let run = working(&fake, label).await;
        ended(&fake, &run, 1, "engine-stop", Some(2));
        close(&fake, &run).await;
        for n in 2..=sessions {
            started(&fake, &run, n);
            if n < sessions || over {
                let next = (n < sessions).then_some(n + 1);
                ended(&fake, &run, n, "test-report", next);
            }
        }
        let v = views(&fake, label, &run).await;
        let both = [("say --next", v.next.as_str()), ("finish", &v.finish)];
        if over {
            tell(label, &both, &[], &[REPORT]);
            tell(label, &both[..1], &[ENDING], &[]);
        } else {
            tell(label, &both, &[REPORT], &[ENDING, "asks again"]);
        }
        // A plain `ham say` names no switch that the service refuses.
        let o = ham(&home(&fake, label), &["say", &run, "m"]).await;
        tell(label, &[("say", &text(&o.stderr))], &[], &["--next"]);
    }
}

/// Issue 1507: the start of the session could not open the run to messages. The refusal says that the next session takes them again, and a
/// plain `ham say` names no switch; once the user's cancel is recorded, or the run delivers, no next session comes and no view names one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_run_closed_to_messages_names_a_next_session_only_while_one_can_start() {
    let fake = Fake::start().await;
    for (label, end) in [
        ("story-shut", ""),
        ("story-shut-cancel", "cancel"),
        ("story-shut-delivers", "delivers"),
    ] {
        let run = working(&fake, label).await;
        ended(&fake, &run, 1, "time-limit", Some(2));
        close(&fake, &run).await;
        word(
            &fake,
            &run,
            json!({"kind": "messages-closed", "session": 2, "decidedAt": AT}),
        );
        started(&fake, &run, 2);
        match end {
            "cancel" => cancelled(&fake, &run),
            "delivers" => delivers(&fake, &run),
            _ => {}
        }
        let h = home(&fake, label);
        let next = text(&ham(&h, &["say", &run, "m", "--next"]).await.stderr);
        let plain = text(&ham(&h, &["say", &run, "m"]).await.stderr);
        tell(
            label,
            &[("say", &plain)],
            &["is not waiting for you"],
            &["--next"],
        );
        let (says, never) = if end.is_empty() {
            ("if the run's next session starts", ENDING)
        } else {
            (ENDING, "next session starts")
        };
        tell(label, &[("say --next", &next)], &[says], &[never]);
    }
}

/// The user stopped the run while a new session was to follow the lost one: none does, and no view says that one starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_after_a_cancel_no_view_says_that_a_session_starts() {
    let fake = Fake::start().await;
    let label = "story-cancel";
    let run = working(&fake, label).await;
    let q = fake.mem.needs_input(&run, "engine_stop");
    accepted(&fake, &run, &q, SAY);
    lost(&fake, &run, 1, Some(2));
    let v =
        json!({"kind": "cancel-recorded", "requestedAt": AT, "session": 1, "sessionLive": false});
    word(&fake, &run, v);
    let v = views(&fake, label, &run).await;
    let all = [
        ("say --next", v.next.as_str()),
        ("say --status", &v.status),
        ("watch", &v.watch),
        ("finish", &v.finish),
        ("app", now_words(&v.app)),
    ];
    tell(
        label,
        &all,
        &["its session was lost before it used your answer; the run ends"],
        &["asks again", "Session 2 starts"],
    );
    assert_eq!(v.json["input"]["history"][0]["then"], "end");
}

/// What stays: an open question is asked, a stored answer waits, a taken one is taken, an accepted `finish` ends the run, and once the run
/// has ended every view says so. Each view uses the words of the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_while_the_session_lives_and_after_the_run_every_view_says_the_same() {
    let fake = Fake::start().await;
    for (label, action, took, over, says) in [
        ("story-stored", SAY, false, false, WAITS),
        ("story-taken", SAY, true, false, "the session took it"),
        (
            "story-finish",
            "finish",
            false,
            false,
            "answered with finish, waiting for the session to take it",
        ),
        (
            "story-ended",
            SAY,
            false,
            true,
            "your answer reached no session",
        ),
    ] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        accepted(&fake, &run, &q, action);
        if took {
            taken(&fake, &run, &q, action);
        }
        if over {
            fake.mem.block_direct_run(&run, "no session answered", None);
        }
        let v = views(&fake, label, &run).await;
        let last = &v.json["input"]["history"][0]["status"];
        assert!(last.as_str().unwrap().contains(says), "{label}: {last}");
        let all = [
            ("say --status", v.status.as_str()),
            ("watch", &v.watch),
            ("app", &v.app),
        ];
        tell(label, &all, &[says], &["asks again"]);
        let next = match (action, over) {
            (_, true) => "has ended",
            ("finish", _) => "takes no further turn",
            _ => "waiting for Cline to finish its turn",
        };
        tell(label, &[("say --next", &v.next)], &[next], &[]);
    }
    let run = working(&fake, "story-open").await;
    fake.mem.needs_input(&run, "engine_stop");
    let v = views(&fake, "story-open", &run).await;
    assert_eq!(v.json["input"]["open"]["n"], 1, "{}", v.json["input"]);
    tell("story-open", &[("watch", &v.watch)], &["needs input"], &[]);
    tell("story-open", &[("app", &v.app)], &["Cline needs you"], &[]);
    tell(
        "story-open",
        &[("say --next", &v.next)],
        &["is waiting for your answer"],
        &[],
    );
    assert_eq!(
        fake.mem.controls_of(&run).len(),
        1,
        "the finish was sent: {}",
        v.finish
    );
}

/// A question the worker closed: the words of its close stay after the service's word that the session ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_the_close_the_worker_wrote_stays_after_the_end_of_its_session() {
    let fake = Fake::start().await;
    for (label, kind, extra, how) in [
        (
            "story-used",
            PROGRESS_INPUT_RECEIVED,
            json!({"action": SAY}),
            "answered:continue_with_prompt",
        ),
        (
            "story-deadline",
            PROGRESS_INPUT_CLOSED,
            json!({"how": "deadline"}),
            "deadline",
        ),
    ] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        fake.mem.input_event(&run, kind, &q, extra);
        ended(&fake, &run, 1, "time-limit", Some(2));
        let v = views(&fake, label, &run).await;
        assert_eq!(v.json["input"]["history"][0]["how"], how, "{label}");
        tell(
            label,
            &[("finish", &v.finish)],
            &[],
            &["closed when its session"],
        );
    }
}

/// The view of the run's own events.
fn view(fake: &Fake, run: &str) -> ham_core::state::RunView {
    let mut state = ham_core::state::RunState::new(run);
    let g = fake.mem.inner.lock().unwrap();
    for e in g.events.iter().filter(|e| e.run_id == run) {
        state.apply(e.clone());
    }
    state.view()
}

/// A followed `ham watch` has said that a new session starts and asks again. When none does it says so, once, and the card of the run that
/// ended names no session that never started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_follow_takes_back_the_session_that_never_started() {
    let fake = Fake::start().await;
    for (label, handed_over) in [("story-follow-lost", false), ("story-follow-limit", true)] {
        let run = working(&fake, label).await;
        fake.mem.needs_input(&run, "engine_stop");
        let mut memo = ham::watch::InputMemo::new();
        memo.lines(&view(&fake, &run));
        if handed_over {
            ended(&fake, &run, 1, "time-limit", Some(2));
        } else {
            lost(&fake, &run, 1, Some(2));
        }
        let said = memo.lines(&view(&fake, &run)).join("\n");
        // The question of a session that handed over stays open until the next one starts (issue 1368).
        assert_eq!(said.contains(AGAIN), !handed_over, "TRIGGER ABSENT: {said}");
        delivers(&fake, &run);
        let said = memo.lines(&view(&fake, &run)).join("\n");
        assert!(said.contains("Question 1 closed"), "{label}: {said}");
        assert!(said.contains("; the run ends."), "{label}: {said}");
        assert_eq!(
            memo.lines(&view(&fake, &run)),
            Vec::<String>::new(),
            "{label}"
        );
        fake.mem
            .complete_direct_run(&run, DirectOutcome::ReportedDone, None);
        let card = ham_core::render::final_card(&view(&fake, &run), &Default::default());
        assert!(!card.contains("session 2 started"), "{label}: {card}");
        assert!(card.contains("the run ended"), "{label}: {card}");
    }
}

/// The cancel arrives while the session after the lost one starts: it has not written its start, and the service says that it lives. The app
/// does not say that none starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_cancel_while_the_next_session_starts_does_not_deny_it() {
    let fake = Fake::start().await;
    let run = working(&fake, "story-cancel-starting").await;
    lost(&fake, &run, 1, Some(2));
    let v =
        json!({"kind": "cancel-recorded", "requestedAt": AT, "session": 2, "sessionLive": true});
    word(&fake, &run, v);
    let app = crate::i1375_answer_words::app_words(&fake, &run);
    let now = now_words(&app);
    assert!(now.contains("Session 1 was lost"), "{now}");
    assert!(!now.contains("no new session starts"), "{now}");
}

/// The start of the next session was refused, and the user cancelled while the run delivered: the cancel is not why no session started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_cancel_during_the_delivery_is_not_the_reason() {
    let fake = Fake::start().await;
    let run = working(&fake, "story-cancel-delivery").await;
    lost(&fake, &run, 1, Some(2));
    delivers(&fake, &run);
    let v = json!({"kind": "cancel-recorded", "requestedAt": AT, "session": 1, "sessionLive": false, "delivering": true});
    word(&fake, &run, v);
    fake.mem
        .complete_direct_run(&run, DirectOutcome::ReportedDone, None);
    let card = ham_core::render::final_card(&view(&fake, &run), &Default::default());
    assert!(
        card.contains("no new session started, so the run ended"),
        "{card}"
    );
    assert!(!card.contains("you had stopped the run"), "{card}");
}

/// The next session did start and worked: a followed `ham watch` that told the question of the lost one tells it once, also when the run ends
/// later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_follow_tells_a_question_once_when_the_next_session_started() {
    let fake = Fake::start().await;
    let run = working(&fake, "story-follow-once").await;
    fake.mem.needs_input(&run, "engine_stop");
    let mut memo = ham::watch::InputMemo::new();
    memo.lines(&view(&fake, &run));
    lost(&fake, &run, 1, Some(2));
    let said = memo.lines(&view(&fake, &run)).join("\n");
    assert!(said.contains("Question 1 closed"), "TRIGGER ABSENT: {said}");
    started(&fake, &run, 2);
    memo.lines(&view(&fake, &run));
    ended(&fake, &run, 2, "run-time", None);
    delivers(&fake, &run);
    let said = memo.lines(&view(&fake, &run)).join("\n");
    assert!(!said.contains("Question 1 closed"), "{said}");
}

/// A `ham watch` that is opened after a hand-over that no session followed does not say that one starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_a_watch_opened_late_names_no_session_that_never_started() {
    let fake = Fake::start().await;
    let run = working(&fake, "story-late-watch").await;
    ended(&fake, &run, 1, "time-limit", Some(2));
    let first = |fake: &Fake| {
        let mut memo = ham::watch::InputMemo::new();
        memo.lines(&view(fake, &run)).join("\n")
    };
    assert!(first(&fake).contains("session 2 starts"), "TRIGGER ABSENT");
    delivers(&fake, &run);
    let said = first(&fake);
    assert!(said.contains("Session 1"), "{said}");
    assert!(!said.contains("session 2 starts"), "{said}");
}

/// Between two sessions: the answer the first one never used waits for nobody, and a message waits for the next one, also after a `finish`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_after_a_hand_over_an_unused_answer_holds_nothing_back() {
    let fake = Fake::start().await;
    for (label, action) in [
        ("story-between-say", SAY),
        ("story-between-finish", "finish"),
    ] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        accepted(&fake, &run, &q, action);
        ended(&fake, &run, 1, "time-limit", Some(2));
        let v = views(&fake, label, &run).await;
        let told = [
            ("say --status", v.status.as_str()),
            ("watch", &v.watch),
            ("finish", &v.finish),
            ("app", now_words(&v.app)),
        ];
        tell(label, &told, &["your answer was not used", AGAIN], &[WAITS]);
        tell(
            label,
            &[("say --next", &v.next)],
            &["waiting for the run's next session"],
            &[],
        );
    }
}

/// A waiting message is told alike by `ham say --status`, `ham watch` and its JSON while the next session has not started, and the JSON names
/// no session that never started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_the_lists_of_messages_and_of_sessions_tell_the_same() {
    let fake = Fake::start().await;
    let label = "story-lists";
    let run = working(&fake, label).await;
    let h = home(&fake, label);
    let sent = ham(&h, &["say", &run, "m", "--next"]).await;
    assert!(
        text(&sent.stdout).contains("to finish its turn"),
        "TRIGGER ABSENT"
    );
    lost(&fake, &run, 1, Some(2));
    let waits = "waiting for the run's next session";
    let v = views(&fake, label, &run).await;
    let json = v.json["messages"][0]["status"].as_str().unwrap();
    let all = [
        ("say --status", v.status.as_str()),
        ("watch", &v.watch),
        ("json", json),
    ];
    tell(label, &all, &[waits], &["to finish its turn"]);
    assert_eq!(v.json["lostSessions"][0]["nextSession"], 2);
    delivers(&fake, &run);
    let v = views(&fake, label, &run).await;
    for list in ["lostSessions", "sessionList"] {
        let row = &v.json[list][0];
        assert_eq!(row["then"], "end", "{list}: {row}");
        assert!(
            row.get("nextSession").is_none_or(Value::is_null),
            "{list}: {row}"
        );
    }
}

/// `ham say` waits for its answer to be taken while the session ends: it says how the question closed, and that the answer was not used.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_ham_say_hears_that_the_session_ended() {
    use ham::commands::{AnswerOptions, Timing, Want, answer, answered_json, answered_text};
    use std::time::Duration;
    let fake = Fake::start().await;
    let signer = ham::sigv4::Signer::new(support::REGION, support::creds());
    let plane = ham::https::HttpsPlane::new(&fake.endpoint, signer).unwrap();
    let api = ham::api::Api::new(std::sync::Arc::new(plane));
    let opts = AnswerOptions {
        timing: Timing {
            ack_wait: Duration::from_millis(1_500),
            resend_after: Duration::from_secs(60),
            poll: Duration::from_millis(50),
        },
        ..AnswerOptions::default()
    };
    for (label, took) in [("story-say-ends", false), ("story-say-took", true)] {
        let run = working(&fake, label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        let want = Want::Say("poll the log".into());
        let (a, ()) = tokio::join!(answer(&api, &run, &want, &opts), async {
            while fake.mem.controls_of(&run).is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if took {
                taken(&fake, &run, &q, SAY);
            }
            ended(&fake, &run, 1, "run-time", None);
        });
        let a = a.unwrap();
        let line = answered_json(&a);
        assert_eq!(line["result"], "closed", "{label}: {line}");
        assert_eq!(line["how"], "session-ended", "{label}: {line}");
        assert_eq!(line["then"], "end", "{label}: {line}");
        let (said, code) = answered_text(&a);
        assert_eq!(code, i32::from(!took), "{label}: {said}");
    }
}

/// The entry of a lost session whose announced session never started says what the run delivers once that is known: from the delivery on. Before
/// it, and for a run that ended without a delivery, the entry has no `delivers`, which pins what stays; and an entry of the service keeps its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_the_json_says_what_a_run_delivers_after_a_session_that_never_started() {
    let fake = Fake::start().await;
    for (label, step, says) in [
        ("story-delivers", "delivers", json!("copy")),
        ("story-delivers-cancel", "cancel", Value::Null),
        ("story-delivers-blocked", "blocked", Value::Null),
    ] {
        let run = working(&fake, label).await;
        lost(&fake, &run, 1, Some(2));
        match step {
            "cancel" => word(
                &fake,
                &run,
                json!({"kind": "cancel-recorded", "requestedAt": AT, "delivering": false, "sessionLive": false}),
            ),
            _ => delivers(&fake, &run),
        }
        if step == "blocked" {
            let v = json!({"status": "blocked", "phase": "delivering"});
            fake.mem.harness(&run, EventType::GoalStatus, v);
        }
        let row = &views(&fake, label, &run).await.json["lostSessions"][0];
        assert_eq!(row["then"], "end", "{label}: {row}");
        assert_eq!(row["delivers"], says, "{label}: {row}");
    }
}

/// A question of a lost session that another one followed, while the run delivers: no view says that the run ended with that session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_an_earlier_lost_question_does_not_end_the_run() {
    let fake = Fake::start().await;
    let label = "story-earlier-question";
    let run = working(&fake, label).await;
    let q = fake.mem.needs_input(&run, "engine_stop");
    accepted(&fake, &run, &q, SAY);
    lost(&fake, &run, 1, Some(2));
    started(&fake, &run, 2);
    // The run machine closes the run to messages before it plans the delivery.
    close(&fake, &run).await;
    delivers(&fake, &run);
    let v = views(&fake, label, &run).await;
    let last = &v.json["input"]["history"][0];
    assert_eq!(last["how"], "session-lost", "{last}");
    assert!(last.get("then").is_none(), "{last}");
    let told = [
        ("say --status", v.status.as_str()),
        ("json", last["status"].as_str().unwrap()),
    ];
    let story = ["its session was lost before it used your answer"];
    tell(label, &told, &story, &["the run ends", AGAIN]);
    // No message goes to a run that ends, and the refusal names no session that ended it.
    let next = [("say --next", v.next.as_str())];
    tell(label, &next, &[ENDING], &["is pending", "last question"]);
    // The run ends all the same, and a command that finds no question says so with the way on.
    let way = ["no new one is planned", "ham continue"];
    tell(label, &[("finish", v.finish.as_str())], &way, &[AGAIN]);
}
