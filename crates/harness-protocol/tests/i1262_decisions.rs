//! Issue 1262 (protocol 1.83.0): the record of a decision raised ahead, its bounds, its event and the order of `GET /v1/decisions`.
#![allow(clippy::unwrap_used)]

use harness_protocol::decisions::{
    CUT_MARKER, DecisionFile, DecisionRecordsPayload, DecisionRow, DecisionsItem,
    MAX_PAYLOAD_BYTES, MAX_RECORD_BYTES, MAX_RECORDS, bounded, decisions_sk, needed_by_unix,
    open_rows, parse, sort_rows,
};
use harness_protocol::envelope::{
    Authority, Envelope, EventType, MAX_INLINE_PAYLOAD_BYTES, Payload, SCHEMA_VERSION, validate,
};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{Keyed, StoreItem};

const RECORD: &str = "Question: Ship the export as CSV or as JSON first?\nOptions:\n- csv: the finance team can open it today\n- json: the API clients get it first\nPick: csv\nNeeded by: 2026-12-11T09:00Z\nWithout an answer: the run ships CSV and leaves JSON for a follow-up\n";

#[test]
fn i1262_a_record_reads_its_five_lines_and_is_open_without_an_answer() {
    let d = parse(RECORD);
    assert_eq!(d.question, "Ship the export as CSV or as JSON first?");
    assert_eq!(
        d.options,
        vec![
            "csv: the finance team can open it today".to_string(),
            "json: the API clients get it first".to_string()
        ]
    );
    assert_eq!(d.pick, "csv");
    assert_eq!(d.needed_by, "2026-12-11T09:00Z");
    assert_eq!(
        d.without_answer,
        "the run ships CSV and leaves JSON for a follow-up"
    );
    assert_eq!(d.answer, None);
    assert!(d.is_open());
    let closed = parse(&format!("{RECORD}Answer: json first\n"));
    assert_eq!(closed.answer.as_deref(), Some("json first"));
    assert!(!closed.is_open());
}

#[test]
fn i1262_the_needed_by_time_is_utc_with_minutes_or_seconds_and_nothing_else() {
    assert_eq!(needed_by_unix("2026-12-11T09:00Z"), Some(1_796_979_600));
    assert_eq!(needed_by_unix("2026-12-11T09:00:30Z"), Some(1_796_979_630));
    for bad in [
        "tomorrow",
        "2026-12-11",
        "2026-12-11 09:00Z",
        "2026-12-11T09:00+01:00",
        "",
    ] {
        assert_eq!(needed_by_unix(bad), None, "{bad}");
    }
}

#[test]
fn i1262_the_payload_keeps_path_order_cuts_a_long_record_with_a_marker_and_counts_what_it_leaves_out()
 {
    let long = format!("{RECORD}{}", "x".repeat(MAX_RECORD_BYTES * 2));
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (".ham/decisions/b.md".into(), RECORD.as_bytes().to_vec()),
        (".ham/decisions/a.md".into(), long.into_bytes()),
    ];
    for n in 0..MAX_RECORDS {
        files.push((
            format!(".ham/decisions/z{n:02}.md"),
            RECORD.as_bytes().to_vec(),
        ));
    }
    let p = bounded(files);
    assert_eq!(p.records.len(), MAX_RECORDS);
    assert_eq!(
        p.omitted, 2,
        "files past the count are counted, never dropped in silence"
    );
    assert_eq!(p.records[0].path, ".ham/decisions/a.md");
    assert!(p.records[0].cut);
    assert!(p.records[0].text.ends_with(CUT_MARKER));
    assert!(p.records[0].text.len() <= MAX_RECORD_BYTES + CUT_MARKER.len());
    assert_eq!(p.records[1].path, ".ham/decisions/b.md");
    assert!(!p.records[1].cut);
    assert!(serde_json::to_vec(&p).unwrap().len() <= MAX_PAYLOAD_BYTES);
    const { assert!(MAX_PAYLOAD_BYTES < MAX_INLINE_PAYLOAD_BYTES) };
}

fn set(texts: &[(&str, &str)]) -> DecisionRecordsPayload {
    DecisionRecordsPayload {
        records: texts
            .iter()
            .map(|(p, t)| DecisionFile {
                path: (*p).into(),
                text: (*t).into(),
                cut: false,
            })
            .collect(),
        omitted: 0,
    }
}

#[test]
fn i1262_open_rows_leave_out_an_answered_record_and_the_order_is_needed_by_then_run_then_path() {
    let later = RECORD.replace("2026-12-11T09:00Z", "2026-12-12T09:00Z");
    let answered = format!("{RECORD}Answer: csv\n");
    let untimed = RECORD.replace("2026-12-11T09:00Z", "when the export ships");
    let mut rows: Vec<DecisionRow> = open_rows(
        "01RUNB0000000000000000000B",
        GoalStatus::Active,
        &set(&[("b.md", &later), ("a.md", &answered), ("c.md", &untimed)]),
    );
    rows.extend(open_rows(
        "01RUNA0000000000000000000A",
        GoalStatus::Complete,
        &set(&[("y.md", &later), ("x.md", RECORD)]),
    ));
    sort_rows(&mut rows);
    let order: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r.run_id.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        order,
        vec![
            ("01RUNA0000000000000000000A", "x.md"),
            ("01RUNA0000000000000000000A", "y.md"),
            ("01RUNB0000000000000000000B", "b.md"),
            ("01RUNB0000000000000000000B", "c.md"),
        ]
    );
    assert_eq!(
        rows[3].needed_by, "when the export ships",
        "shown as written, never dropped"
    );
    assert_eq!(rows[0].run_status, GoalStatus::Complete);
    assert_eq!(rows[0].pick, "csv");
    assert_eq!(rows[0].question, "Ship the export as CSV or as JSON first?");
}

#[test]
fn i1262_decision_records_is_an_agent_event_that_changes_no_status() {
    let t = EventType::DecisionRecords;
    assert_eq!(t.as_str(), "decision.records");
    assert_eq!(t.required_authority(), Authority::Agent);
    assert!(!t.changes_goal_status());
    assert_eq!(EventType::ALL.last(), Some(&EventType::SessionCapabilities));
    assert!(EventType::ALL.contains(&t));
    let payload = bounded(vec![(".ham/decisions/a.md".into(), RECORD.into())]);
    assert_eq!(payload.records.len(), 1);
    let e = Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: "01J00000000000000000000000".into(),
        run_id: "r".into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: 1,
        ts: "2026-12-09T20:00:00Z".into(),
        event_type: t,
        authority: Authority::Agent,
        payload: Payload::Inline {
            value: serde_json::to_value(payload).unwrap(),
        },
    };
    validate(&e).unwrap();
    let mut harness = e.clone();
    harness.authority = Authority::Harness;
    assert!(validate(&harness).is_err());
}

#[test]
fn i1262_the_item_sits_beside_the_run_item_under_its_own_sort_key() {
    let item = DecisionsItem {
        run_id: "R1".into(),
        agent_id: "direct".into(),
        event_id: "01J00000000000000000000000".into(),
        records: DecisionRecordsPayload::default(),
    };
    let k = StoreItem::Decisions(Box::new(item)).key();
    assert_eq!(
        (k.pk.as_str(), k.sk.as_str()),
        ("RUN#R1", "DECISIONS#direct")
    );
    assert_eq!(decisions_sk("direct"), "DECISIONS#direct");
}
