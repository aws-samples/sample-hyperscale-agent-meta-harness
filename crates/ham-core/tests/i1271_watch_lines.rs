//! Issue 1271: the lines of a session watch over several backends. Each line about a run takes the backend as an optional input: `None`
//! gives the bytes of a watch of one backend, an alias adds a member `backend` to the JSON and ` on <alias>` after the run id of the plain
//! line. A heartbeat, a stale line and the summary of `--once` over several backends name each backend, and the pure rules say which
//! backends failed their last read and which have gone without a complete read for `--stale-after`.
#![allow(clippy::unwrap_used)]

use ham_core::session_watch::{
    BackendState, Counts, Kind, Transition, ZipRef, ack_json, ack_json_on, ack_plain, ack_plain_on,
    failed, heartbeat_json_of, heartbeat_plain_of, registered_json, registered_json_on,
    registered_plain, registered_plain_on, stale_json_of, stale_of, stale_plain_of,
    summary_json_of, summary_plain_of, total,
};
use harness_protocol::goal::GoalStatus;
use harness_protocol::session_watch::WatchAckResponse;
use serde_json::json;
use std::time::Duration;

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const T: &str = "01M5A2R7K3000000000000000A";

fn transition() -> Transition {
    Transition {
        run_id: RUN.into(),
        transition_id: T.into(),
        kind: Kind::Complete,
        reason: None,
        outcome: Some("done".into()),
        label: Some("reported done".into()),
        zip: Some(ZipRef {
            artifact_id: "ART1".into(),
            sha256: "ab".repeat(32),
            size_bytes: 3000,
        }),
        pr_url: None,
        artifact: None,
        progress: None,
        missing: Vec::new(),
        next: format!("ham pull {RUN}"),
    }
}

fn state(
    alias: &str,
    at: Option<&str>,
    runs: usize,
    error: Option<&str>,
    quiet_s: u64,
) -> BackendState {
    BackendState {
        alias: alias.into(),
        last_read: at.map(str::to_string),
        counts: Counts {
            runs,
            open: runs.min(1),
            outstanding: runs,
        },
        silent: Vec::new(),
        error: error.map(str::to_string),
        quiet: Duration::from_secs(quiet_s),
    }
}

fn names(v: &[&BackendState]) -> Vec<String> {
    v.iter().map(|s| s.alias.clone()).collect()
}

#[test]
fn i1271_watch_a_transition_names_its_backend_and_none_gives_the_bytes_of_one_backend() {
    let t = transition();
    assert_eq!(t.json_on("s1", None), t.json("s1"));
    assert_eq!(t.plain_on("s1", None), t.plain("s1"));
    let j = t.json_on("s1", Some("spare"));
    assert_eq!(j["transition"]["backend"], json!("spare"), "{j}");
    let mut without = j.clone();
    without["transition"]
        .as_object_mut()
        .unwrap()
        .remove("backend");
    assert_eq!(without, t.json("s1"), "only the member is added");
    let p = t.plain_on("s1", Some("spare"));
    assert_eq!(
        p,
        t.plain("s1")
            .replacen(&format!("run {RUN} "), &format!("run {RUN} on spare "), 1),
        "{p}"
    );
    assert!(
        p.starts_with(&format!(
            "session s1: run {RUN} on spare complete (transition {T})"
        )),
        "{p}"
    );
    // The acknowledgment names no backend: the run's own id finds it.
    assert!(
        p.ends_with(&format!(
            "acknowledge: ham watch --session s1 --ack {RUN}:{T}"
        )),
        "{p}"
    );
}

#[test]
fn i1271_watch_registered_and_ack_lines_name_their_backend() {
    assert_eq!(
        registered_json_on("s1", RUN, GoalStatus::Active, None),
        registered_json("s1", RUN, GoalStatus::Active)
    );
    assert_eq!(
        registered_plain_on("s1", RUN, GoalStatus::Active, None),
        registered_plain("s1", RUN, GoalStatus::Active)
    );
    assert_eq!(
        registered_json_on("s1", RUN, GoalStatus::Paused, Some("work")),
        json!({"session": "s1", "registered": {"runId": RUN, "status": "paused", "backend": "work"}})
    );
    assert_eq!(
        registered_plain_on("s1", RUN, GoalStatus::Active, Some("work")),
        format!("session s1: run {RUN} on work is in the session (active)")
    );
    let a: WatchAckResponse = serde_json::from_value(
        json!({"runId": RUN, "session": "s1", "transitionId": T, "recorded": true, "acks": [T]}),
    )
    .unwrap();
    assert_eq!(ack_json_on("s1", &a, None), ack_json("s1", &a));
    assert_eq!(ack_plain_on("s1", &a, None), ack_plain("s1", &a));
    assert_eq!(
        ack_json_on("s1", &a, Some("spare"))["ack"]["backend"],
        json!("spare")
    );
    assert_eq!(
        ack_plain_on("s1", &a, Some("spare")),
        format!(
            "session s1: run {RUN} on spare transition {T} acknowledged; later watches of the session leave it out"
        )
    );
}

#[test]
fn i1271_watch_the_rules_name_the_backends_that_failed_and_those_gone_stale() {
    let states = vec![
        state("work", Some("2026-12-10T10:00:00Z"), 2, None, 3),
        state(
            "spare",
            Some("2026-12-10T09:58:00Z"),
            1,
            Some("not reachable: refused"),
            120,
        ),
        state("lab", None, 0, Some("not reachable: refused"), 301),
    ];
    assert_eq!(names(&failed(&states)), vec!["spare", "lab"]);
    assert_eq!(
        names(&stale_of(&states, Duration::from_secs(300))),
        vec!["lab"]
    );
    assert_eq!(
        names(&stale_of(&states, Duration::from_secs(120))),
        vec!["spare", "lab"]
    );
    assert!(stale_of(&states, Duration::from_secs(302)).is_empty());
    // The totals count the backends that had a complete read, each with the counts of its last one.
    assert_eq!(
        total(&states),
        Counts {
            runs: 3,
            open: 2,
            outstanding: 3
        }
    );
}

#[test]
fn i1271_watch_a_heartbeat_names_each_backend_and_the_reason_one_failed() {
    let mut work = state("work", Some("2026-12-10T10:00:00Z"), 2, None, 3);
    work.silent = vec![(RUN.into(), "2026-12-10T09:00:00Z".into())];
    let states = vec![
        work,
        state(
            "spare",
            None,
            0,
            Some("not reachable: connection refused"),
            4,
        ),
        state("lab", None, 0, None, 1),
    ];
    assert_eq!(
        heartbeat_plain_of("s1", &states),
        format!(
            "session s1: heartbeat: work: last complete read 2026-12-10T10:00:00Z: 2 runs, 1 open, 2 outstanding transitions; \
the stage of work has heard nothing from the session of run {RUN} since 2026-12-10T09:00:00Z; \
spare: not reachable: connection refused (no complete read yet); lab: no complete read yet"
        )
    );
    let j = heartbeat_json_of("s1", &states);
    let h = &j["heartbeat"];
    assert_eq!(j["session"], json!("s1"));
    assert_eq!(
        h["lastCompleteRead"],
        json!(null),
        "a backend not read yet: {j}"
    );
    assert_eq!(
        (h["runs"].clone(), h["outstanding"].clone()),
        (json!(2), json!(2))
    );
    assert_eq!(
        h["failed"],
        json!([{"backend": "spare", "error": "not reachable: connection refused"}])
    );
    assert_eq!(h["backends"][0]["backend"], json!("work"));
    assert_eq!(h["backends"][1]["lastCompleteRead"], json!(null));
    assert_eq!(
        h["silent"],
        json!([{"runId": RUN, "silentSince": "2026-12-10T09:00:00Z", "backend": "work"}])
    );
    // Every backend read: the oldest of their reads; one with no run says so; one whose last read failed after a complete one says both.
    let read = vec![
        state(
            "work",
            Some("2026-12-10T10:00:00Z"),
            1,
            Some("the list of runs could not be read: down"),
            1,
        ),
        state("spare", Some("2026-12-10T09:59:00Z"), 0, None, 1),
    ];
    assert_eq!(
        heartbeat_json_of("s1", &read)["heartbeat"]["lastCompleteRead"],
        json!("2026-12-10T09:59:00Z")
    );
    assert_eq!(
        heartbeat_plain_of("s1", &read),
        "session s1: heartbeat: work: last complete read 2026-12-10T10:00:00Z: 1 run, 1 open, 1 outstanding transition; \
its last read failed: the list of runs could not be read: down; \
spare: last complete read 2026-12-10T09:59:00Z: no run carries the session there yet"
    );
}

#[test]
fn i1271_watch_a_stale_line_names_only_the_backends_gone_stale() {
    let states = vec![
        state("work", Some("2026-12-10T10:00:00Z"), 2, None, 3),
        state(
            "spare",
            Some("2026-12-10T09:50:00Z"),
            1,
            Some("not reachable: refused"),
            301,
        ),
        state("lab", None, 0, None, 302),
    ];
    let after = Duration::from_secs(300);
    assert_eq!(
        stale_plain_of("s1", &states, after),
        "session s1: the watch is stale: spare: no complete read since 2026-12-10T09:50:00Z (not reachable: refused); \
lab: no read completed since the watch started (the stage did not answer a read within 300 seconds); nothing here says the runs are fine"
    );
    assert_eq!(
        stale_json_of("s1", &states, after),
        json!({"session": "s1", "stale": {
        "lastCompleteRead": null,
        "error": "spare: not reachable: refused; lab: the stage did not answer a read within 300 seconds",
        "backends": [
            {"backend": "spare", "lastCompleteRead": "2026-12-10T09:50:00Z", "error": "not reachable: refused"},
            {"backend": "lab", "lastCompleteRead": null, "error": "the stage did not answer a read within 300 seconds"}
        ]}})
    );
}

#[test]
fn i1271_watch_the_summary_of_once_names_each_backend_and_the_one_not_read() {
    let all = vec![
        state("work", Some("2026-12-10T10:00:00Z"), 2, None, 0),
        state("spare", Some("2026-12-10T10:00:01Z"), 1, None, 0),
    ];
    assert_eq!(
        summary_plain_of("s1", &all),
        "session s1: 3 runs, 2 open, 3 outstanding transitions (work: 2 runs, 1 open, 2 outstanding transitions; spare: 1 run, 1 open, 1 outstanding transition)"
    );
    assert_eq!(
        summary_json_of("s1", &all),
        json!({"session": "s1", "summary": {"runs": 3, "open": 2, "outstanding": 3,
            "backends": [
                {"backend": "work", "runs": 2, "open": 1, "outstanding": 2},
                {"backend": "spare", "runs": 1, "open": 1, "outstanding": 1}
            ],
            "failed": []}})
    );
    let one_failed = vec![
        state("work", Some("2026-12-10T10:00:00Z"), 2, None, 0),
        state("lab", None, 0, Some("not reachable: refused"), 0),
    ];
    assert_eq!(
        summary_plain_of("s1", &one_failed),
        "session s1: 2 runs, 1 open, 2 outstanding transitions (work: 2 runs, 1 open, 2 outstanding transitions); \
lab: not reachable: refused; nothing here says the runs of lab are fine"
    );
    let j = summary_json_of("s1", &one_failed);
    assert_eq!(
        j["summary"]["failed"],
        json!([{"backend": "lab", "error": "not reachable: refused"}])
    );
    assert_eq!(j["summary"]["backends"].as_array().unwrap().len(), 1, "{j}");
}
