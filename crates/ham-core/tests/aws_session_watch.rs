//! Issue 1245: the client's pure part of a session watch. `--session <name>` on a start and on `ham continue` becomes the request's
//! `watchSession`; `ham watch --session <name>` parses to its own command, so `ham watch [<runId>]` stays as it was. From a run's summary
//! and its harness events the watch derives the transitions (the id is the ULID of the record each comes from), leaves out the ones the
//! stage holds as acknowledged, and prints each one once per process.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, WatchAck, WatchSessionArgs, parse};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};
use ham_core::session_watch::{Counts, Kind, Printed, oldest_of, outstanding, transitions};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const T: &str = "01M5A2R7K3000000000000000A";

fn usage(args: &[&str]) -> String {
    let e = parse(args).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

fn inputs() -> DirectInputs {
    DirectInputs {
        rules: vec![],
        nudge: None,
        skills: vec![],
        attachments: vec![],
        uploads: Vec::new(),
        review: None,
        engine_config: None,
        test_command: None,
    }
}

fn direct(args: &[&str]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1245_session_on_a_start_and_a_follow_up_becomes_watch_session() {
    let d = direct(&["Write one file", "--s3-only", "--direct", "--session", "s1"]);
    assert_eq!(d.watch_session.as_deref(), Some("s1"));
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &d,
        inputs(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert_eq!(r.watch_session.as_deref(), Some("s1"));
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["watchSession"], json!("s1"));
    let plain = direct(&["Write one file", "--s3-only", "--direct"]);
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &plain,
        inputs(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert!(!serde_json::to_string(&r).unwrap().contains("watchSession"));
    // The argv the terminal app rebuilds carries it.
    let inv = parse(&["Write one file", "--s3-only", "--direct", "--session", "s1"]).unwrap();
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{:?}", inv.to_argv());
    match parse(&["continue", RUN, "more", "--session", "s1"])
        .unwrap()
        .command
    {
        Command::Continue(d, _) => assert_eq!(d.watch_session.as_deref(), Some("s1")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1245_a_bad_session_on_a_start_is_a_usage_error() {
    for bad in ["S1", "-x", "a/b", ""] {
        let e = usage(&["p", "--s3-only", "--direct", "--session", bad]);
        assert!(e.contains("--session"), "{e}");
    }
    let long = "a".repeat(65);
    usage(&["p", "--s3-only", "--direct", "--session", &long]);
    let e = usage(&[
        "p",
        "--s3-only",
        "--direct",
        "--session",
        "s1",
        "--session",
        "s2",
    ]);
    assert!(e.contains("twice"), "{e}");
    let e = usage(&["p", "--s3-only", "--session", "s1"]);
    assert!(e.contains("--session is an option of a direct run"), "{e}");
}

#[test]
fn i1245_watch_session_parses_to_its_own_command() {
    assert_eq!(
        parse(&["watch", "--session", "s1"]).unwrap().command,
        Command::WatchSession(WatchSessionArgs {
            session: "s1".into(),
            once: false,
            oldest: false,
            heartbeat_s: None,
            stale_after_s: None,
            ack: None,
            until: Vec::new(),
            no_progress_after_s: None,
        })
    );
    assert_eq!(
        parse(&[
            "watch",
            "--session",
            "s1",
            "--once",
            "--heartbeat",
            "5",
            "--stale-after",
            "30"
        ])
        .unwrap()
        .command,
        Command::WatchSession(WatchSessionArgs {
            session: "s1".into(),
            once: true,
            oldest: false,
            heartbeat_s: Some(5),
            stale_after_s: Some(30),
            ack: None,
            until: Vec::new(),
            no_progress_after_s: None,
        })
    );
    let ack = format!("{RUN}:{T}");
    assert_eq!(
        parse(&["watch", "--session", "s1", "--ack", &ack])
            .unwrap()
            .command,
        Command::WatchSession(WatchSessionArgs {
            session: "s1".into(),
            once: false,
            oldest: false,
            heartbeat_s: None,
            stale_after_s: None,
            ack: Some(WatchAck {
                run_id: RUN.into(),
                transition_id: T.into()
            }),
            until: Vec::new(),
            no_progress_after_s: None,
        })
    );
    for args in [
        vec!["watch", "--session", "s1", "--once", "--json"],
        vec!["watch", "--session", "s1", "--ack", ack.as_str()],
        vec![
            "watch",
            "--session",
            "s1",
            "--heartbeat",
            "60",
            "--stale-after",
            "300",
        ],
    ] {
        let inv = parse(&args).unwrap();
        assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{:?}", inv.to_argv());
    }
    // `ham watch` without the option is the command it always was.
    assert!(matches!(
        parse(&["watch", RUN, "--once"]).unwrap().command,
        Command::Watch { once: true, .. }
    ));
}

#[test]
fn i1245_watch_session_refuses_what_it_cannot_take() {
    let ack = format!("{RUN}:{T}");
    for args in [
        vec!["watch", RUN, "--session", "s1"],
        vec!["watch", "--session", "s1", "--no-download"],
        vec!["watch", "--session", "s1", "--session", "s2"],
        vec!["watch", "--session", "Bad"],
        vec!["watch", "--ack", ack.as_str()],
        vec!["watch", "--session", "s1", "--ack", ack.as_str(), "--once"],
        vec!["watch", "--session", "s1", "--ack", "no-colon"],
        vec!["watch", "--session", "s1", "--ack", "x:y"],
        vec!["watch", "--session", "s1", "--heartbeat", "0"],
        vec!["watch", "--session", "s1", "--heartbeat", "86401"],
        vec!["watch", "--session", "s1", "--stale-after", "0"],
        vec!["watch", "--session", "s1", "--stale-after", "x"],
        vec!["watch", "--heartbeat", "5"],
    ] {
        usage(&args);
    }
}

#[test]
fn i1245_the_help_names_the_session_forms_and_keeps_the_watch_form() {
    let text = ham_core::help::command_text("watch").unwrap();
    assert!(
        text.contains("ham watch [<runId>] [--no-download] [--once]"),
        "{text}"
    );
    assert!(
        text.contains(
            "ham watch --session <name> [--once] [--heartbeat <seconds>] [--stale-after <seconds>]"
        ),
        "{text}"
    );
    assert!(
        text.contains("ham watch --session <name> --ack <runId>:<transitionId>"),
        "{text}"
    );
    let top = ham_core::help::top_text();
    assert!(top.contains("--session <name>"), "{top}");
    let follow = ham_core::help::command_text("continue").unwrap();
    assert!(follow.contains("--session <name>"), "{follow}");
}

// ---- the transitions of a run -------------------------------------------------------------------------------------------------------

fn summary(extra: Value) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-09T09:00:00Z", "ownerPrincipalArn": "caller", "watchSession": "s1"
    });
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    serde_json::from_value(v).unwrap()
}

/// A ULID that sorts by `n`.
fn id(n: u32) -> String {
    format!("01M5A2R7K30000000000000{n:03}")
}

fn event(n: u32, t: EventType, authority: Authority, value: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id(n),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: "2026-12-09T09:00:00Z".into(),
        event_type: t,
        authority,
        payload: Payload::Inline { value },
    }
}

fn harness(n: u32, t: EventType, value: Value) -> Envelope {
    event(n, t, Authority::Harness, value)
}

const SHA: &str = "5a1c0de50000000000000000000000000000000000000000000000000000beef";

/// The events of a run that completed with a zip and a pull request.
fn completed(start: u32) -> Vec<Envelope> {
    vec![
        harness(start, EventType::RunCreated, json!({"mode": "direct"})),
        harness(
            start + 1,
            EventType::GoalStatus,
            json!({"status": "active", "phase": "green"}),
        ),
        harness(
            start + 2,
            EventType::DeliveryPr,
            json!({"url": "https://example.invalid/pr/7"}),
        ),
        harness(
            start + 3,
            EventType::GoalStatus,
            json!({"status": "complete", "phase": "delivering"}),
        ),
        harness(
            start + 4,
            EventType::DeliveryReady,
            json!({"artifactId": "ART1", "sha256": SHA, "sizeBytes": 3000}),
        ),
        harness(
            start + 5,
            EventType::RunCompleted,
            json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done"}),
        ),
    ]
}

#[test]
fn i1245_a_complete_run_gives_one_transition_with_its_zip_and_its_pull_request() {
    let s = summary(json!({"status": "complete", "phase": "delivering"}));
    let all = transitions(&s, &completed(1), true);
    assert_eq!(all.len(), 1, "{all:?}");
    let t = &all[0];
    assert_eq!(t.kind, Kind::Complete);
    assert_eq!(t.transition_id, id(4), "the id of the status event");
    assert_eq!(t.run_id, RUN);
    let zip = t.zip.as_ref().unwrap();
    assert_eq!(
        (
            zip.artifact_id.as_str(),
            zip.sha256.as_str(),
            zip.size_bytes
        ),
        ("ART1", SHA, 3000)
    );
    assert_eq!(t.pr_url.as_deref(), Some("https://example.invalid/pr/7"));
    assert_eq!(t.label.as_deref(), Some("Cline reported done"));
    assert!(t.missing.is_empty(), "{:?}", t.missing);
    assert_eq!(t.next, format!("ham pull {RUN}"));
    // The JSON line carries the reference and never a download link.
    let line = t.json_at("s1", None, false);
    assert_eq!(line["session"], json!("s1"));
    assert_eq!(line["transition"]["zip"]["sha256"], json!(SHA), "{line}");
    assert_eq!(line["transition"]["transitionId"], json!(id(4)), "{line}");
    assert!(!line.to_string().contains("X-Amz"), "{line}");
    let plain = t.plain_at("s1", None, false);
    assert!(
        plain.contains(&id(4)) && plain.contains(SHA) && plain.contains("complete"),
        "{plain}"
    );
}

#[test]
fn i1245_a_status_without_its_records_names_what_is_missing() {
    let mut events = completed(1);
    events.truncate(4); // complete, and no zip nor run.completed yet
    let s = summary(json!({"status": "complete"}));
    // A read that does not wait (the `--once` read) prints it and names what is missing.
    let all = transitions(&s, &events, true);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        all[0].missing,
        vec!["run.completed".to_string(), "zip".to_string()]
    );
    // A follow holds it back until the records come.
    assert!(transitions(&s, &events, false).is_empty());
}

#[test]
fn i1245_paused_blocked_waiting_held_lost_and_stopped_each_have_their_record() {
    let paused = summary(
        json!({"status": "paused", "statusReason": "total_time: the run used the 24 hours it was given"}),
    );
    let mut events = completed(1);
    events[3] = harness(4, EventType::GoalStatus, json!({"status": "paused"}));
    events[5] = harness(6, EventType::RunCompleted, json!({"status": "paused"}));
    let t = transitions(&paused, &events, true);
    assert_eq!(t.len(), 1, "{t:?}");
    assert_eq!(t[0].kind, Kind::Paused);
    assert_eq!(
        t[0].reason.as_deref(),
        Some("total_time: the run used the 24 hours it was given")
    );
    assert_eq!(t[0].next, format!("ham resume {RUN}"));

    let blocked = summary(json!({"status": "blocked"}));
    let events = vec![
        harness(1, EventType::RunCreated, json!({})),
        harness(
            2,
            EventType::GoalBlocked,
            json!({"reason": "the session ended before any work was saved"}),
        ),
        harness(3, EventType::GoalStatus, json!({"status": "blocked"})),
        harness(4, EventType::RunCompleted, json!({"status": "blocked"})),
    ];
    let t = transitions(&blocked, &events, true);
    assert_eq!((t.len(), t[0].kind), (1, Kind::Blocked));
    assert_eq!(
        t[0].reason.as_deref(),
        Some("the session ended before any work was saved")
    );
    assert_eq!(t[0].next, format!("ham pull {RUN} --snapshot"));
    assert!(
        t[0].missing.is_empty(),
        "a blocked run has no zip to miss: {:?}",
        t[0].missing
    );

    let waiting = summary(
        json!({"needsInput": {"requestId": T, "reason": "engine_stop", "title": "Cline needs you"}}),
    );
    let t = transitions(
        &waiting,
        &[harness(1, EventType::RunCreated, json!({}))],
        true,
    );
    assert_eq!(
        (t.len(), t[0].kind, t[0].transition_id.as_str()),
        (1, Kind::Waiting, T)
    );
    assert_eq!(t[0].reason.as_deref(), Some("Cline needs you"));

    let held = summary(json!({"startWhen": {"at": "2027-01-05T09:00:00Z"}}));
    let t = transitions(&held, &[harness(1, EventType::RunCreated, json!({}))], true);
    assert_eq!(
        (t.len(), t[0].kind, t[0].transition_id.clone()),
        (1, Kind::Held, id(1))
    );

    let lost = vec![
        harness(1, EventType::RunCreated, json!({})),
        harness(
            2,
            EventType::RunWaiting,
            json!({"kind": "session-lost", "session": 1}),
        ),
    ];
    let t = transitions(&summary(json!({})), &lost, true);
    assert_eq!(
        (t.len(), t[0].kind, t[0].transition_id.clone()),
        (1, Kind::Lost, id(2))
    );

    // A run that run.aborted cleared: one transition, `stopped`, and its status event is part of it.
    let stopped = vec![
        harness(1, EventType::RunCreated, json!({})),
        harness(2, EventType::GoalStatus, json!({"status": "cleared"})),
        harness(
            3,
            EventType::RunAborted,
            json!({"status": "ABORTED", "cause": "stopped by an operator", "stoppedAt": "2026-12-09T09:05:00Z"}),
        ),
    ];
    let t = transitions(&summary(json!({"status": "cleared"})), &stopped, true);
    assert_eq!(
        (t.len(), t[0].kind, t[0].transition_id.clone()),
        (1, Kind::Stopped, id(3)),
        "{t:?}"
    );
    assert!(
        t[0].reason
            .as_deref()
            .unwrap()
            .contains("stopped by an operator")
    );
}

#[test]
fn i1245_only_harness_records_count() {
    let events = vec![
        harness(1, EventType::RunCreated, json!({})),
        event(
            2,
            EventType::GoalStatus,
            Authority::Agent,
            json!({"status": "complete"}),
        ),
        event(
            3,
            EventType::RunWaiting,
            Authority::Agent,
            json!({"kind": "session-lost"}),
        ),
    ];
    assert!(transitions(&summary(json!({})), &events, true).is_empty());
}

#[test]
fn i1245_acknowledged_ids_are_left_out_and_a_process_prints_each_id_once() {
    let s = summary(json!({"status": "complete", "watchAcks": [id(4)]}));
    let all = transitions(&s, &completed(1), true);
    assert!(
        outstanding(&s, all.clone()).is_empty(),
        "the stage holds it as acknowledged"
    );
    let s = summary(json!({"status": "complete"}));
    let open = outstanding(&s, all);
    assert_eq!(open.len(), 1);
    let mut printed = Printed::default();
    assert!(printed.offer(&open[0]));
    assert!(
        !printed.offer(&open[0]),
        "the same run and id is printed once"
    );
    let c = Counts {
        runs: 3,
        open: 1,
        outstanding: 2,
    };
    assert_eq!((c.runs, c.open, c.outstanding), (3, 1, 2));
}

/// Review of issue 1245, LOW (b): a repeated `--ack`, `--heartbeat` or `--stale-after` is refused, as a repeated `--session` is.
#[test]
fn i1245_ack_heartbeat_and_stale_after_given_twice_are_refused() {
    let ack = format!("{RUN}:{T}");
    for args in [
        vec![
            "watch",
            "--session",
            "s1",
            "--ack",
            ack.as_str(),
            "--ack",
            ack.as_str(),
        ],
        vec![
            "watch",
            "--session",
            "s1",
            "--heartbeat",
            "5",
            "--heartbeat",
            "6",
        ],
        vec![
            "watch",
            "--session",
            "s1",
            "--stale-after",
            "5",
            "--stale-after",
            "6",
        ],
    ] {
        let e = usage(&args);
        assert!(e.contains("twice"), "{args:?}: {e}");
    }
}

/// Issue 1251: the pick of `--oldest`: of the outstanding transitions, the one with the smallest transition id (a ULID: the oldest
/// change), ties by run id; none from none. The order they come in does not matter.
#[test]
fn i1251_the_oldest_is_the_smallest_transition_id_then_run_id() {
    let other = "01M5A2R7K3C9XJ4D8E6FQ0WT1A";
    let t = |run: &str, n: u32| {
        let mut x =
            transitions(&summary(json!({"status": "complete"})), &completed(1), true).remove(0);
        x.run_id = run.into();
        x.transition_id = id(n);
        x
    };
    let all = vec![t(RUN, 9), t(RUN, 3), t(other, 7), t(RUN, 5)];
    let got = oldest_of(&all).unwrap();
    assert_eq!(
        (got.run_id.as_str(), got.transition_id.clone()),
        (RUN, id(3))
    );
    let mut rev = all.clone();
    rev.reverse();
    assert_eq!(oldest_of(&rev), oldest_of(&all));
    // The same id in two runs: the smaller run id.
    let tie = vec![t(RUN, 2), t(other, 2)];
    assert_eq!(oldest_of(&tie).unwrap().run_id, other);
    assert!(oldest_of(&[]).is_none());
}

/// Issue 1251: `ham watch --session <name> --oldest` parses to the session watch with `--oldest`, keeps `--heartbeat` and `--stale-after`,
/// round-trips through the argv the terminal app rebuilds, and is a read.
#[test]
fn i1251_oldest_parses_as_a_read_of_the_session() {
    let inv = parse(&[
        "watch",
        "--session",
        "s1",
        "--oldest",
        "--heartbeat",
        "5",
        "--stale-after",
        "30",
    ])
    .unwrap();
    let argv = inv.to_argv();
    assert!(argv.iter().any(|a| a == "--oldest"), "{argv:?}");
    assert_eq!(parse(&argv).unwrap(), inv, "{argv:?}");
    assert_eq!(
        ham_core::registry::effects_of(&inv.command),
        ham_core::registry::Effects::NONE,
        "--oldest only reads"
    );
    let text = ham_core::help::command_text("watch").unwrap();
    assert!(
        text.contains(
            "ham watch --session <name> --oldest [--heartbeat <seconds>] [--stale-after <seconds>]"
        ),
        "{text}"
    );
}

/// Issue 1251: `--oldest` needs `--session`, and is refused beside `--once` or `--ack` and when given twice, each with words that name it.
#[test]
fn i1251_oldest_is_refused_without_session_with_once_or_ack_and_twice() {
    let ack = format!("{RUN}:{T}");
    let cases: [(Vec<&str>, &[&str]); 5] = [
        (vec!["watch", "--oldest"], &["--oldest", "--session"]),
        (
            vec!["watch", "--session", "s1", "--oldest", "--once"],
            &["--oldest", "--once"],
        ),
        (
            vec!["watch", "--session", "s1", "--once", "--oldest"],
            &["--oldest", "--once"],
        ),
        (
            vec![
                "watch",
                "--session",
                "s1",
                "--oldest",
                "--ack",
                ack.as_str(),
            ],
            &["--oldest", "--ack"],
        ),
        (
            vec!["watch", "--session", "s1", "--oldest", "--oldest"],
            &["--oldest", "twice"],
        ),
    ];
    for (args, words) in cases {
        let e = usage(&args);
        assert!(!e.contains("unknown option"), "{args:?}: {e}");
        for w in words {
            assert!(e.contains(w), "{args:?} names {w}: {e}");
        }
    }
}

/// Review of issue 1245, LOW (d): a run the stage queued for its update has an empty start condition, which the summary leaves out, and
/// `updateWaitSince`: it reads held.
#[test]
fn i1245_a_run_queued_for_a_stage_update_reads_held() {
    let queued = summary(json!({"updateWaitSince": "2026-12-09T09:00:00Z"}));
    let t = transitions(
        &queued,
        &[harness(1, EventType::RunCreated, json!({}))],
        true,
    );
    assert_eq!(t.len(), 1, "{t:?}");
    assert_eq!((t[0].kind, t[0].transition_id.clone()), (Kind::Held, id(1)));
    assert_eq!(
        t[0].reason.as_deref(),
        Some("held until the stage's update ends")
    );
    // A run with no condition and no wait is not held.
    let t = transitions(
        &summary(json!({})),
        &[harness(1, EventType::RunCreated, json!({}))],
        true,
    );
    assert!(t.is_empty(), "{t:?}");
}
