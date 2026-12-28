//! Issue 1263: the runway of a deployment, computed from the rows `ham runs` reads (`ham_core::runway`). Each case builds its rows from
//! JSON as `GET /v1/runs` sends them and fixes the time now, so no test reads a clock.
#![allow(clippy::unwrap_used)]

use ham_core::run_index::RunRow;
use ham_core::runway::{self, Basis, RUNWAY_HISTORY};
use harness_protocol::common::rfc3339_of_unix;
use harness_protocol::direct::DEFAULT_MAX_RUN_S;
use serde_json::{Value, json};

/// 2026-12-09T12:00:00Z.
const NOW: i64 = 1_796_817_600;
const H: i64 = 3_600;

fn t(offset: i64) -> String {
    rfc3339_of_unix(NOW + offset)
}

fn row(id: &str, status: &str, extra: Value) -> RunRow {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": t(-30 * 24 * H), "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    serde_json::from_value(v).unwrap()
}

/// A finished run with `status`, created `ago` seconds before now, that took `secs` seconds from its start request to its end.
fn done(id: &str, status: &str, ago: i64, secs: i64) -> RunRow {
    row(
        id,
        status,
        json!({"createdAt": t(-ago), "lastActivity": t(-ago + secs)}),
    )
}

fn working(id: &str, ago: i64) -> RunRow {
    row(id, "active", json!({"createdAt": t(-ago)}))
}

fn held_at(id: &str, at: i64) -> RunRow {
    row(
        id,
        "active",
        json!({"createdAt": t(-60), "phase": "planning", "startWhen": {"at": t(at)}}),
    )
}

fn held_after(id: &str, after: &str) -> RunRow {
    row(
        id,
        "active",
        json!({"createdAt": t(-60), "phase": "planning", "startWhen": {"afterRun": after}}),
    )
}

/// Three delivered runs of 1 h, 2 h and 4 h: the median is 2 h.
fn history3() -> Vec<RunRow> {
    vec![
        done("D1", "complete", 50 * H, H),
        done("D2", "paused", 40 * H, 2 * H),
        done("D3", "stalled", 30 * H, 4 * H),
    ]
}

/// A clock text a test can read back: the UTC time in angle brackets.
fn clock(epoch: i64) -> String {
    format!("<{}>", rfc3339_of_unix(epoch))
}

#[test]
fn i1263_the_median_of_an_odd_count_is_the_middle_value() {
    let mut rows = history3();
    rows.push(working("W1", 0));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.basis, Basis::Median);
    assert_eq!(r.basis_runs, 3);
    assert_eq!(r.basis_seconds, 2 * H);
    assert_eq!(r.runs, 1);
    assert_eq!(r.end, Some(NOW + 2 * H));
}

#[test]
fn i1263_the_median_of_an_even_count_is_the_mean_of_the_two_middle_values_rounded_down() {
    let rows = vec![
        done("D1", "complete", 50 * H, 100),
        done("D2", "complete", 40 * H, 201),
        done("D3", "complete", 30 * H, 300),
        done("D4", "complete", 20 * H, 9_000),
        working("W1", 0),
    ];
    let r = runway::of(&rows, NOW);
    assert_eq!(r.basis_runs, 4);
    assert_eq!(r.basis_seconds, 250, "(201 + 300) / 2 rounded down");
}

#[test]
fn i1263_only_delivered_runs_that_are_no_probe_and_have_an_end_after_their_creation_are_measured() {
    let mut rows = history3();
    for (id, status) in [
        ("B1", "blocked"),
        ("C1", "cleared"),
        ("U1", "usage_limited"),
        ("L1", "budget_limited"),
    ] {
        rows.push(done(id, status, 20 * H, 10 * H));
    }
    let mut probe = done("P1", "complete", 20 * H, 10 * H);
    probe.summary.kind = Some(harness_protocol::common::RunKind::Probe);
    rows.push(probe);
    // No lastActivity, an end before the creation, a creation that is no time: left out.
    rows.push(row("N1", "complete", json!({"createdAt": t(-20 * H)})));
    rows.push(row(
        "N2",
        "complete",
        json!({"createdAt": t(-20 * H), "lastActivity": t(-21 * H)}),
    ));
    rows.push(row(
        "N3",
        "complete",
        json!({"createdAt": "not a time", "lastActivity": t(-21 * H)}),
    ));
    rows.push(working("W1", 0));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.basis_runs, 3, "{r:?}");
    assert_eq!(r.basis_seconds, 2 * H);
}

#[test]
fn i1263_at_most_the_twenty_runs_with_the_newest_end_are_measured() {
    assert_eq!(RUNWAY_HISTORY, 20);
    // 20 runs of 1 h that ended recently and, listed first, one of 100 h that ended long ago: the old one is left out.
    let mut rows = vec![done("OLD", "complete", 400 * H, 100 * H)];
    rows.extend((0..20).map(|i| done(&format!("D{i:02}"), "complete", (i + 2) * H, H)));
    rows.push(working("W1", 0));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.basis_runs, 20);
    assert_eq!(r.basis_seconds, H);
}

#[test]
fn i1263_a_working_run_counts_the_median_less_what_it_has_run_and_never_below_zero() {
    let mut rows = history3();
    rows.push(working("W1", H / 2));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.end, Some(NOW + 2 * H - H / 2));
    assert_eq!(r.seconds, 2 * H - H / 2);

    let mut rows = history3();
    rows.push(working("W1", 5 * H));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.runs, 1);
    assert_eq!(r.end, Some(NOW), "past its counted time: it ends now");
    assert_eq!(r.seconds, 0);
    assert_eq!(r.tenths(), 0);
}

#[test]
fn i1263_a_run_held_until_a_time_counts_from_that_time_or_from_now_when_it_has_passed() {
    let mut rows = history3();
    rows.push(held_at("H1", 3 * H));
    assert_eq!(runway::of(&rows, NOW).end, Some(NOW + 5 * H));

    let mut rows = history3();
    rows.push(held_at("H1", -3 * H));
    assert_eq!(runway::of(&rows, NOW).end, Some(NOW + 2 * H));

    // A run that waits for the stage's update holds a time already reached: it counts from now.
    let mut rows = history3();
    rows.push(row(
        "U1",
        "active",
        json!({"createdAt": t(-60), "updateWaitSince": t(-60), "startWhen": {"at": t(-60)}}),
    ));
    let r = runway::of(&rows, NOW);
    assert_eq!((r.runs, r.end), (1, Some(NOW + 2 * H)));
}

#[test]
fn i1263_a_run_held_after_another_run_counts_after_that_runs_expected_end() {
    // After a working run: that run's end plus the median.
    let mut rows = history3();
    rows.push(working("W1", H / 2));
    rows.push(held_after("H1", "W1"));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.runs, 2);
    assert_eq!(r.end, Some(NOW + (2 * H - H / 2) + 2 * H));

    // After a delivered run: from now.
    let mut rows = history3();
    rows.push(held_after("H1", "D3"));
    let r = runway::of(&rows, NOW);
    assert_eq!((r.runs, r.end), (1, Some(NOW + 2 * H)));

    // After a run that is not in the listing: from now.
    let mut rows = history3();
    rows.push(held_after("H1", "GONE"));
    assert_eq!(runway::of(&rows, NOW).end, Some(NOW + 2 * H));

    // After a run that ended without delivering: the stage will not start it.
    let mut rows = history3();
    rows.push(done("B1", "blocked", 3 * H, H));
    rows.push(held_after("H1", "B1"));
    let r = runway::of(&rows, NOW);
    assert_eq!((r.runs, r.end), (0, None));
}

#[test]
fn i1263_a_chain_of_held_runs_follows_the_rule_run_by_run_and_a_loop_counts_from_now() {
    let mut rows = history3();
    // Listed newest first, as the service lists them: the chain is read whatever the order.
    rows.push(held_after("H2", "H1"));
    rows.push(held_after("H1", "W1"));
    rows.push(working("W1", 0));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.runs, 3);
    assert_eq!(r.end, Some(NOW + 6 * H));

    // A chain that starts at a run that will not start: none of it is counted.
    let mut rows = history3();
    rows.push(done("B1", "blocked", 3 * H, H));
    rows.push(held_after("H1", "B1"));
    rows.push(held_after("H2", "H1"));
    assert_eq!(runway::of(&rows, NOW).runs, 0);

    // A loop, which the stage refuses: each counts from now.
    let mut rows = history3();
    rows.push(held_after("H1", "H2"));
    rows.push(held_after("H2", "H1"));
    let r = runway::of(&rows, NOW);
    assert_eq!((r.runs, r.end), (2, Some(NOW + 2 * H)));
}

#[test]
fn i1263_a_cancelled_run_and_a_probe_run_are_not_counted() {
    let mut rows = history3();
    rows.push(row(
        "X1",
        "active",
        json!({"createdAt": t(0), "cancelRequestedAt": t(0)}),
    ));
    rows.push(row(
        "P1",
        "active",
        json!({"createdAt": t(0), "kind": "probe"}),
    ));
    let r = runway::of(&rows, NOW);
    assert_eq!((r.runs, r.end), (0, None));
}

#[test]
fn i1263_no_delivered_run_counts_the_ceiling_of_a_run() {
    let rows = vec![done("B1", "blocked", 3 * H, H), working("W1", 0)];
    let r = runway::of(&rows, NOW);
    assert_eq!(r.basis, Basis::Ceiling);
    assert_eq!(r.basis_runs, 0);
    assert_eq!(r.basis_seconds, i64::from(DEFAULT_MAX_RUN_S));
    assert_eq!(r.end, Some(NOW + i64::from(DEFAULT_MAX_RUN_S)));
}

#[test]
fn i1263_nothing_queued_is_none_and_still_reports_the_basis() {
    let r = runway::of(&history3(), NOW);
    assert_eq!((r.runs, r.end, r.seconds), (0, None, 0));
    assert_eq!(
        (r.basis, r.basis_runs, r.basis_seconds),
        (Basis::Median, 3, 2 * H)
    );
    assert_eq!(r.line_for(None, clock), "runway: none queued");
    let r = runway::of(&[], NOW);
    assert_eq!((r.basis, r.basis_runs), (Basis::Ceiling, 0));
    assert_eq!(r.line_for(None, clock), "runway: none queued");
}

#[test]
fn i1263_the_runs_run_side_by_side_so_the_end_is_the_latest_end_not_the_sum() {
    let mut rows = history3();
    rows.push(working("W1", 0));
    rows.push(working("W2", 0));
    rows.push(held_at("H1", H));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.runs, 3);
    assert_eq!(r.end, Some(NOW + 3 * H));
    assert_eq!(r.seconds, 3 * H);
}

#[test]
fn i1263_text_members_that_hold_estimate_lines_change_nothing() {
    let plain = {
        let mut rows = history3();
        rows.push(working("W1", H / 2));
        rows.push(held_after("H1", "W1"));
        rows
    };
    let texts = json!({
        "outcome": "Estimate: 3 cycles. the work took 2 cycles",
        "title": "Estimate 40 cycles; The work took 9 cycles.",
        "name": "the work took 2 cycles",
        "statusReason": "stalled: Estimate: 1 cycles.",
    });
    let noisy: Vec<RunRow> = plain
        .iter()
        .map(|r| {
            let mut v = serde_json::to_value(r).unwrap();
            for (k, x) in texts.as_object().unwrap() {
                v[k] = x.clone();
            }
            serde_json::from_value(v).unwrap()
        })
        .collect();
    assert_eq!(noisy[0].outcome.as_deref(), texts["outcome"].as_str());
    assert_eq!(noisy[0].name.as_deref(), texts["name"].as_str());
    assert_eq!(runway::of(&plain, NOW), runway::of(&noisy, NOW));
    assert_eq!(
        runway::of(&plain, NOW).line_for(None, clock),
        runway::of(&noisy, NOW).line_for(None, clock)
    );
}

#[test]
fn i1263_the_line_of_a_median_says_the_hours_the_runs_the_measured_median_its_count_and_the_end() {
    let mut rows: Vec<RunRow> = (0..12)
        .map(|i| done(&format!("D{i:02}"), "complete", (i + 30) * H, 5_760))
        .collect();
    for i in 0..3 {
        rows.push(working(&format!("W{i}"), 0));
    }
    rows.push(held_at("H1", 4 * H + 54 * 60));
    let r = runway::of(&rows, NOW);
    assert_eq!(r.tenths(), 65);
    assert_eq!(
        r.line_for(None, clock),
        format!(
            "runway: about 6.5 h (4 queued and working runs, each counted at 1.6 h, the measured median of the last 12 delivered runs from start request to end); the queue runs out at about <{}>",
            t(4 * H + 54 * 60 + 5_760)
        )
    );
    assert_eq!(
        r.line_for(Some("spare"), clock),
        r.line_for(None, clock)
            .replacen("runway:", "runway spare:", 1)
    );

    // One run measured, one run counted.
    let rows = vec![done("D1", "complete", 5 * H, H), working("W1", 0)];
    assert_eq!(
        runway::of(&rows, NOW).line_for(None, clock),
        format!(
            "runway: about 1.0 h (1 queued and working run, counted at 1.0 h, the measured time of 1 delivered run from start request to end); the queue runs out at about <{}>",
            t(H)
        )
    );
}

#[test]
fn i1263_the_line_of_the_ceiling_says_it_counts_the_limit_of_a_run() {
    let r = runway::of(&[working("W1", 0)], NOW);
    assert_eq!(
        r.line_for(None, clock),
        format!(
            "runway: about 24.0 h (1 queued and working run, counted at the 24 h limit of a run: no delivered run to measure); the queue runs out at about <{}>",
            t(24 * H)
        )
    );
    let r = runway::of(&[working("W1", 0), working("W2", 0)], NOW);
    let line = r.line_for(None, clock);
    assert!(
        line.starts_with("runway: about 24.0 h (2 queued and working runs, each counted at the 24 h limit of a run: no delivered run to measure); "),
        "{line}"
    );
}

#[test]
fn i1263_a_runway_of_zero_says_the_queue_runs_out_now_with_no_clock() {
    let mut rows = history3();
    rows.push(working("W1", 5 * H));
    assert_eq!(
        runway::of(&rows, NOW).line_for(None, clock),
        "runway: about 0.0 h (1 queued and working run, counted at 2.0 h, the measured median of the last 3 delivered runs from start request to end); the queue runs out now"
    );
}

#[test]
fn i1263_the_json_carries_the_members_of_the_line_and_no_time_now() {
    let mut rows = history3();
    rows.push(working("W1", H / 2));
    let r = runway::of(&rows, NOW);
    assert_eq!(
        r.json(),
        json!({"hours": 1.5, "endsAt": t(H + H / 2), "runs": 1, "basis": "median", "basisRuns": 3, "basisSeconds": 2 * H})
    );
    let r = runway::of(&[], NOW);
    assert_eq!(
        r.json(),
        json!({"hours": 0.0, "runs": 0, "basis": "ceiling", "basisRuns": 0, "basisSeconds": DEFAULT_MAX_RUN_S})
    );
}

#[test]
fn i1263_the_utc_date_clock_writes_the_date_the_time_and_utc() {
    assert_eq!(
        runway::utc_date_clock(NOW + 8 * H + 40 * 60),
        "2026-12-09 20:40 UTC"
    );
}

#[test]
fn i1263_runs_takes_no_runway_and_writes_it_back_to_its_words() {
    use ham_core::command::{Command, parse};
    let inv = parse(&["runs", "--no-runway"]).unwrap();
    assert_eq!(
        inv.command,
        Command::Runs {
            probes: false,
            no_runway: true
        }
    );
    assert_eq!(inv.to_argv(), ["runs", "--no-runway"]);
    let both = parse(&["runs", "--probes", "--no-runway", "--json"]).unwrap();
    assert_eq!(
        both.command,
        Command::Runs {
            probes: true,
            no_runway: true
        }
    );
    assert_eq!(parse(&both.to_argv()).unwrap(), both);
    assert_eq!(
        parse(&["runs"]).unwrap().command,
        Command::Runs {
            probes: false,
            no_runway: false
        }
    );
}

#[test]
fn i1263_the_help_of_runs_names_the_runway_and_no_runway() {
    let text = ham_core::help::command_text("runs").unwrap();
    assert!(text.contains("ham runs [--probes] [--no-runway]"), "{text}");
    assert!(text.contains("--no-runway"), "{text}");
    assert!(text.contains("runway") && text.contains("median"), "{text}");
    let entry = ham_core::registry::subcommand("runs").unwrap();
    assert_eq!(entry.usage, "[--probes] [--no-runway]");
}
