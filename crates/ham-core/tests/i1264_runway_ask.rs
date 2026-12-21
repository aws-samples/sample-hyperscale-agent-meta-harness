//! Issue 1264: the client setting `run.runway_ask_hours` and the ask for new work that `ham runs` prints when the runway of a deployment
//! falls below it. The row is the fifth from the end of the registry: whole hours from 0 to the longest time one run may be given, 24 by default, 0
//! off; it rides in no request and `ham runs` is its one reader. The ask (`ham_core::runway::ask`) is a pure function of the runway value
//! and the setting: no clock, no I/O and no text member of a row. Each case builds its rows from JSON as `GET /v1/runs` sends them and fixes
//! the time now, so no test reads a clock.
#![allow(clippy::unwrap_used)]

use ham_core::config::{
    Config, KEYS, RUNWAY_ASK_HOURS_DEFAULT, get_key, parse_config, render_config, runway_ask_hours,
    set_key,
};
use ham_core::run_index::RunRow;
use ham_core::runway::{self, Runway};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, Order, ROWS};
use harness_protocol::common::rfc3339_of_unix;
use harness_protocol::direct::MAX_MAX_RUN_S;
use serde_json::{Value, json};

/// 2026-12-09T12:00:00Z.
const NOW: i64 = 1_796_817_600;
const H: i64 = 3_600;
const ID_A: &str = "01M9EC8MHYS8B8XV244B6T9AS8";
const ID_B: &str = "01M9EC8MHYS8B8XV244B6T9AS9";

fn t(offset: i64) -> String {
    rfc3339_of_unix(NOW + offset)
}

fn row(id: &str, status: &str, extra: &Value) -> RunRow {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": t(-30 * 24 * H), "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    serde_json::from_value(v).unwrap()
}

/// Members merged into every row of a listing: none, or text that must not move the ask.
fn with(base: Value, more: &Value) -> Value {
    let mut v = base;
    for (k, x) in more.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

/// Three delivered runs of one hour each: every counted run is counted at 1 h.
fn hour_history_with(more: &Value) -> Vec<RunRow> {
    (1..=3)
        .map(|i| {
            let ago = (20 + 10 * i) * H;
            row(
                &format!("01M9D00000000000000000D00{i}"),
                "complete",
                &with(
                    json!({"createdAt": t(-ago), "lastActivity": t(-ago + H)}),
                    more,
                ),
            )
        })
        .collect()
}

fn hour_history() -> Vec<RunRow> {
    hour_history_with(&json!({}))
}

fn working_with(id: &str, ago: i64, more: &Value) -> RunRow {
    row(id, "active", &with(json!({"createdAt": t(-ago)}), more))
}

fn working(id: &str, ago: i64) -> RunRow {
    working_with(id, ago, &json!({}))
}

fn runway_of(rows: &[RunRow]) -> Runway {
    runway::of(rows, NOW)
}

/// One delivered hour of history and one run working for `ago` seconds.
fn one_working(ago: i64) -> Vec<RunRow> {
    let mut rows = hour_history();
    rows.push(working(ID_A, ago));
    rows
}

// ---- the row and its reader ----

#[test]
fn i1264_the_ask_setting_is_the_last_row_of_the_registry() {
    let key = Key::lookup("run.runway_ask_hours").expect("the registry knows run.runway_ask_hours");
    assert_eq!(Key::ALL.len(), 84);
    assert_eq!(ROWS.len(), 84);
    assert_eq!(KEYS.len(), 84);
    // The row of the same ticket follows it, then the row of the watch session (issue 1304), the row of the approved model list
    // (issue 1281) and the row of the workflow files (issue 1319), the newest.
    assert_eq!(
        Key::ALL[Key::ALL.len() - 17],
        key,
        "the fourth row before the newest"
    );
    assert_eq!(ROWS[ROWS.len() - 17].key, key);
    assert_eq!(
        KEYS[KEYS.len() - 17],
        ("run.runway_ask_hours", "run.runway_ask_hours")
    );
    let row = key.row();
    assert_eq!(row.name, "run.runway_ask_hours");
    assert_eq!(row.file, ("run", "runway_ask_hours"));
    assert_eq!(
        row.kind,
        Kind::Number {
            min: 0,
            max: MAX_MAX_RUN_S / 3600,
            unit: "hours"
        }
    );
    assert_eq!(MAX_MAX_RUN_S / 3600, 720, "the top of run.max_run_hours");
    assert_eq!(row.kind.type_text(), "whole hours, 0 to 720");
    assert_eq!(row.default, DefaultValue::Number(24));
    assert_eq!(RUNWAY_ASK_HOURS_DEFAULT, 24);
    assert_eq!(row.default_text, "24 hours");
    assert_eq!(row.order, Order::FileOnly);
    assert!(row.flag.is_empty(), "no flag sets it");
    assert!(row.env.is_empty(), "no variable sets it");
    assert_eq!(row.applies, Applies::Now);
    assert_eq!(row.wire, None, "the key rides in no request");
    assert!(!row.security, "the key is no security key");
    assert_eq!(row.since, 1);
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.kind.number_text("0").as_deref(), Some("off"));
    for words in ["ham runs", "runway", "0", "ham runs --no-runway"] {
        assert!(row.help.contains(words), "{words}: {}", row.help);
    }
    assert!(
        !row.help.contains("issue") && !row.help.contains("1264"),
        "shipped text names no issue: {}",
        row.help
    );
}

#[test]
fn i1264_the_reader_holds_the_default_and_takes_zero_and_other_hours() {
    assert_eq!(runway_ask_hours(&Config::default()), 24, "unset is 24");
    for (text, want) in [
        ("configVersion = 1\n[run]\nrunway_ask_hours = 0\n", 0),
        ("configVersion = 1\n[run]\nrunway_ask_hours = 6\n", 6),
        ("configVersion = 1\n[run]\nrunway_ask_hours = 720\n", 720),
    ] {
        assert_eq!(
            runway_ask_hours(&parse_config(text).unwrap()),
            want,
            "{text}"
        );
    }
}

#[test]
fn i1264_a_file_with_an_hour_out_of_range_is_refused_naming_its_line() {
    let e = parse_config("configVersion = 1\n[run]\nrunway_ask_hours = 721\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains("runway_ask_hours"), "{e}");
    assert!(e.contains("line 3"), "the error names the line: {e}");
    for text in [
        "[run]\nrunway_ask_hours = -1\n",
        "[run]\nrunway_ask_hours = \"24\"\n",
    ] {
        let e = parse_config(text).unwrap_err().to_string();
        assert!(e.contains("runway_ask_hours"), "{text}: {e}");
    }
}

#[test]
fn i1264_ham_config_set_takes_zero_to_720_and_refuses_the_rest_with_the_range() {
    let cfg = set_key(&Config::default(), "run.runway_ask_hours", "0").unwrap();
    assert_eq!(
        get_key(&cfg, "run.runway_ask_hours").unwrap().as_deref(),
        Some("0")
    );
    assert_eq!(runway_ask_hours(&cfg), 0);
    let text = render_config(&cfg);
    assert!(
        text.contains("[run]") && text.contains("runway_ask_hours = 0"),
        "{text}"
    );
    assert_eq!(parse_config(&text).unwrap(), cfg);
    let cfg = set_key(&Config::default(), "run.runway_ask_hours", "720").unwrap();
    assert_eq!(runway_ask_hours(&cfg), 720);
    for bad in ["721", "-1"] {
        let e = set_key(&Config::default(), "run.runway_ask_hours", bad)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("run.runway_ask_hours") && e.contains("hours from 0 to 720"),
            "{bad}: {e}"
        );
    }
}

// ---- the run the ask names ----

#[test]
fn i1264_the_runway_names_the_counted_run_that_ends_last() {
    let mut rows = one_working(10 * 60); // ends at now + 50 min
    rows.push(row(
        ID_B,
        "active",
        &json!({"createdAt": t(-60), "phase": "planning", "startWhen": {"at": t(2 * H)}}),
    )); // ends at now + 3 h
    let r = runway_of(&rows);
    assert_eq!(r.end, Some(NOW + 3 * H));
    assert_eq!(r.last.as_deref(), Some(ID_B));
    let r = runway_of(&one_working(0));
    assert_eq!(r.last.as_deref(), Some(ID_A));
}

#[test]
fn i1264_a_tie_names_the_id_that_sorts_last() {
    for order in [[ID_B, ID_A], [ID_A, ID_B]] {
        let mut rows = hour_history();
        rows.extend(order.iter().map(|id| working(id, 0)));
        let r = runway_of(&rows);
        assert_eq!(r.last.as_deref(), Some(ID_B), "{order:?}");
    }
}

#[test]
fn i1264_nothing_queued_names_no_run() {
    let r = runway_of(&hour_history());
    assert_eq!((r.end, r.last), (None, None));
}

// ---- when the ask shows and what it says ----

#[test]
fn i1264_below_the_setting_the_ask_names_the_run_that_ends_last() {
    let r = runway_of(&one_working(0));
    assert_eq!(r.tenths(), 10);
    let a = runway::ask(&r, 24).expect("1.0 h is below 24 h");
    assert_eq!(
        a.line_for(None),
        format!(
            "runway below 24 h: queue more work (ham \"<prompt>\" <target> --direct --after {ID_A} to start when it ends)"
        )
    );
    assert_eq!(
        a.json(),
        json!({"belowHours": 24, "hours": 1.0, "after": ID_A})
    );
}

#[test]
fn i1264_shown_hours_equal_to_the_setting_give_no_ask() {
    // A working run with no history is counted at the 24 h limit of a run: 24.0 h at 24 asks nothing.
    let r = runway_of(&[working(ID_A, 0)]);
    assert_eq!(r.tenths(), 240);
    assert_eq!(runway::ask(&r, 24), None);
    assert!(runway::ask(&r, 25).is_some(), "24.0 h is below 25 h");
    assert_eq!(
        runway::ask(&runway_of(&one_working(0)), 1),
        None,
        "1.0 h at 1"
    );
}

#[test]
fn i1264_a_runway_shown_as_24_point_0_gives_no_ask_at_24() {
    // 23.96 h is shown as 24.0: the shown hours are compared, so "about 24.0 h" never stands beside "below 24 h".
    let r = runway_of(&[working(ID_A, 144)]);
    assert_eq!(r.seconds, 24 * H - 144);
    assert_eq!(r.tenths(), 240);
    assert_eq!(runway::ask(&r, 24), None);
    let r = runway_of(&[working(ID_A, 181)]);
    assert_eq!(r.tenths(), 239);
    assert!(runway::ask(&r, 24).is_some(), "23.9 h is below 24 h");
}

#[test]
fn i1264_above_the_setting_gives_no_ask() {
    assert_eq!(runway::ask(&runway_of(&[working(ID_A, 0)]), 6), None);
    assert_eq!(runway::ask(&runway_of(&one_working(0)), 0), None);
}

#[test]
fn i1264_setting_zero_switches_the_ask_off() {
    assert_eq!(
        runway::ask(&runway_of(&one_working(0)), 0),
        None,
        "a low runway"
    );
    assert_eq!(
        runway::ask(&runway_of(&hour_history()), 0),
        None,
        "nothing queued"
    );
    assert_eq!(runway::ask(&runway_of(&[]), 0), None, "no rows at all");
}

#[test]
fn i1264_nothing_queued_at_24_asks_for_work_with_no_run_to_start_behind() {
    let r = runway_of(&hour_history());
    let a = runway::ask(&r, 24).expect("nothing queued is below 24 h");
    assert_eq!(
        a.line_for(None),
        "runway below 24 h: nothing queued: queue work (ham \"<prompt>\" <target> --direct)"
    );
    assert_eq!(a.json(), json!({"belowHours": 24, "hours": 0.0}));
    assert!(a.json().get("after").is_none());
}

#[test]
fn i1264_counted_runs_past_their_time_still_name_the_run_that_ends_last() {
    let mut rows = hour_history();
    rows.push(working(ID_A, 5 * H));
    rows.push(working(ID_B, 6 * H));
    let r = runway_of(&rows);
    assert_eq!(r.tenths(), 0);
    assert!(
        r.line(|_| String::new())
            .ends_with("the queue runs out now")
    );
    let a = runway::ask(&r, 24).unwrap();
    assert_eq!(
        a.json(),
        json!({"belowHours": 24, "hours": 0.0, "after": ID_B})
    );
    assert_eq!(
        a.line_for(None),
        format!(
            "runway below 24 h: queue more work (ham \"<prompt>\" <target> --direct --after {ID_B} to start when it ends)"
        )
    );
}

#[test]
fn i1264_the_words_with_a_backend_alias_name_the_backend() {
    let a = runway::ask(&runway_of(&one_working(0)), 12).unwrap();
    assert_eq!(
        a.line_for(Some("spare")),
        format!(
            "runway spare below 12 h: queue more work (ham \"<prompt>\" <target> --direct --backend spare --after {ID_A} to start when it ends)"
        )
    );
    let none = runway::ask(&runway_of(&hour_history()), 12).unwrap();
    assert_eq!(
        none.line_for(Some("spare")),
        "runway spare below 12 h: nothing queued: queue work (ham \"<prompt>\" <target> --direct --backend spare)"
    );
    assert_eq!(
        none.line_for(None),
        "runway below 12 h: nothing queued: queue work (ham \"<prompt>\" <target> --direct)"
    );
}

#[test]
fn i1264_every_ask_line_starts_with_its_first_words_and_never_with_a_run_id() {
    for r in [runway_of(&one_working(0)), runway_of(&hour_history())] {
        let a = runway::ask(&r, 24).unwrap();
        assert!(a.line_for(None).starts_with("runway below 24 h: "));
        assert!(
            a.line_for(Some("lab"))
                .starts_with("runway lab below 24 h: ")
        );
    }
}

#[test]
fn i1264_text_members_of_the_rows_do_not_move_the_ask() {
    let texts = json!({
        "outcome": "Estimate: 3 cycles. The work took 2 cycles.",
        "title": "Estimate 40 cycles; the work took 2 cycles",
        "name": "the work took 2 cycles"
    });
    let mut noisy = hour_history_with(&texts);
    noisy.push(working_with(ID_A, 0, &texts));
    assert_eq!(noisy[0].outcome.as_deref(), texts["outcome"].as_str());
    assert_eq!(noisy[3].title.as_deref(), texts["title"].as_str());
    let plain = one_working(0);
    for below in [0, 1, 24, 720] {
        assert_eq!(
            runway::ask(&runway_of(&noisy), below),
            runway::ask(&runway_of(&plain), below),
            "{below}"
        );
    }
    assert!(runway::ask(&runway_of(&noisy), 24).is_some());
}
