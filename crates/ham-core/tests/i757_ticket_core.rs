//! Issue 757 in ham-core: the ticket key of a run and the client's rules around it.
//!
//! - The list row (`run_index::RunRow`) parses with and without `externalRef`, an older list JSON without it parses, and the row takes the
//!   ticket of the search item when the Run item has none.
//! - `ticket::TicketRef`: the reference a person types (`PROJ-123`, `jira:PROJ-123`), the start member it makes, and the exact match on a row
//!   (a key that is a part of another key matches nothing).
//! - The setting `run.same_ticket`: the words `allow`, `warn` and `refuse`, `warn` by default.
//! - The earlier-runs file a start of a key carries: the newest five runs, with their status, stop, base and delivery commits and the
//!   engine's last message when it could be read.
#![allow(clippy::unwrap_used)]

use ham_core::config::{Config, KEYS, get_key, parse_config, set_key};
use ham_core::run_index::{RunIndexItem, RunRow, RunRowsPage};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, ROWS};
use ham_core::ticket::{
    EARLIER_RUNS_FILE, Earlier, SameTicket, TicketRef, earlier_runs_file_named, same_ticket,
};
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};

const ARN: &str = "arn:aws:sts::111111111111:assumed-role/Owner/someone";

fn summary(id: &str, status: &str, created: &str, ticket: Option<Value>) -> Value {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": created, "ownerPrincipalArn": ARN});
    if let Some(t) = ticket {
        v["externalRef"] = t;
    }
    v
}

fn row_of(v: Value) -> RunRow {
    serde_json::from_value(v).unwrap()
}

// ---- the row --------------------------------------------------------------------------------------------------------------------------

#[test]
fn i757_the_row_parses_with_and_without_the_ticket_member() {
    let t = json!({"kind": "jira", "key": "PROJ-123", "url": "https://tracker.example.com/browse/PROJ-123"});
    let with = row_of(summary(
        "01K7A0000000000000000000A1",
        "complete",
        "2026-12-01T10:00:00Z",
        Some(t.clone()),
    ));
    let x = with.summary.external_ref.as_deref().unwrap();
    assert_eq!((x.kind.as_str(), x.key.as_str()), ("jira", "PROJ-123"));
    assert_eq!(serde_json::to_value(&with).unwrap()["externalRef"], t);
    let without = row_of(summary(
        "01K7A0000000000000000000A2",
        "complete",
        "2026-12-01T10:00:00Z",
        None,
    ));
    assert!(without.summary.external_ref.is_none());
    assert!(
        serde_json::to_value(&without)
            .unwrap()
            .get("externalRef")
            .is_none()
    );
}

#[test]
fn i757_an_older_list_without_the_member_parses() {
    let page = json!({"runs": [summary("01K7A0000000000000000000A3", "blocked", "2026-12-01T10:00:00Z", None)],
        "nextToken": "t1"});
    let parsed: RunRowsPage = serde_json::from_value(page).unwrap();
    assert_eq!(parsed.runs.len(), 1);
    assert!(parsed.runs[0].summary.external_ref.is_none());
}

#[test]
fn i757_the_row_takes_the_ticket_of_the_search_item_when_the_run_item_has_none() {
    let item: RunIndexItem = serde_json::from_value(json!({"runId": "01K7A0000000000000000000A4",
        "createdAt": "2026-12-01T10:00:00Z", "promptHead": "Fix it", "externalRef": {"kind": "jira", "key": "PROJ-123"}}))
    .unwrap();
    let bare: RunSummary = serde_json::from_value(summary(
        "01K7A0000000000000000000A4",
        "complete",
        "2026-12-01T10:00:00Z",
        None,
    ))
    .unwrap();
    let row = RunRow::new(bare, Some(&item));
    assert_eq!(row.summary.external_ref.as_deref().unwrap().key, "PROJ-123");
    // A value of another form in the item is left out, and the item is still read.
    let odd: RunIndexItem = serde_json::from_value(json!({"runId": "01K7A0000000000000000000A4",
        "createdAt": "2026-12-01T10:00:00Z", "promptHead": "Fix it", "externalRef": "PROJ-123"}))
    .unwrap();
    assert!(odd.external_ref.is_none());
    assert_eq!(odd.prompt_head, "Fix it");
}

// ---- the reference --------------------------------------------------------------------------------------------------------------------

fn external(kind: &str, key: &str) -> harness_protocol::api::v1::ExternalRef {
    serde_json::from_value(json!({"kind": kind, "key": key})).unwrap()
}

#[test]
fn i757_a_reference_is_a_key_or_a_tracker_and_a_key_and_matches_exactly() {
    let bare = TicketRef::parse("PROJ-123").unwrap();
    assert_eq!(
        (bare.kind.as_deref(), bare.key.as_str()),
        (None, "PROJ-123")
    );
    let kinded = TicketRef::parse("jira:PROJ-123").unwrap();
    assert_eq!(kinded.kind.as_deref(), Some("jira"));
    for (x, want) in [
        (external("jira", "PROJ-123"), true),
        (external("jira", "proj-123"), true),
        (external("linear", "PROJ-123"), true),
        (external("jira", "PROJ-1234"), false),
        (external("jira", "PROJ-12"), false),
        (external("jira", "XPROJ-123"), false),
    ] {
        assert_eq!(bare.matches(&x), want, "{bare:?} {x:?}");
    }
    assert!(kinded.matches(&external("jira", "PROJ-123")));
    assert!(
        !kinded.matches(&external("linear", "PROJ-123")),
        "the tracker counts when it is named"
    );
    // The words the list's `q` gets: the key, or the tracker and the key.
    assert_eq!(bare.query(), "PROJ-123");
    assert_eq!(kinded.query(), "jira:PROJ-123");
    // A start member needs the tracker; the address rides along and is checked by the protocol's rule.
    assert!(bare.member().is_err());
    let with_url = TicketRef::parse("jira:PROJ-123")
        .unwrap()
        .with_url("https://tracker.example.com/browse/PROJ-123")
        .unwrap();
    assert_eq!(
        serde_json::to_value(with_url.member().unwrap()).unwrap(),
        json!({"kind": "jira", "key": "PROJ-123", "url": "https://tracker.example.com/browse/PROJ-123"})
    );
    assert!(
        TicketRef::parse("jira:PROJ-123")
            .unwrap()
            .with_url("https://tracker.example.com/x?token=1")
            .is_err()
    );
    for bad in ["", "jira:", ":PROJ-1", "Jira:PROJ-1", "PROJ 1", "-PROJ"] {
        assert!(TicketRef::parse(bad).is_err(), "{bad:?}");
    }
}

// ---- the setting ----------------------------------------------------------------------------------------------------------------------

#[test]
fn i757_the_setting_same_ticket_takes_allow_warn_and_refuse_and_warns_by_default() {
    let key = Key::lookup("run.same_ticket").expect("the registry has run.same_ticket");
    let row = key.row();
    assert_eq!(row.file, ("run", "same_ticket"));
    assert_eq!(row.kind, Kind::SameTicket);
    assert_eq!(row.default_text, "warn");
    assert_eq!(
        row.default,
        DefaultValue::Absent,
        "a key of words states its default in text, as run.compute does"
    );
    assert_eq!(row.applies, Applies::NextRun);
    assert_eq!(row.group, Group::Run);
    assert_eq!(
        row.wire, None,
        "the client decides; the request carries nothing for it"
    );
    assert_eq!(Kind::SameTicket.type_text(), "allow, warn or refuse");
    for word in ["allow", "warn", "refuse"] {
        assert!(row.help.contains(word), "{}", row.help);
    }
    assert_eq!(ROWS.len(), Key::ALL.len());
    assert!(KEYS.contains(&("run.same_ticket", "run.same_ticket")));
    assert_eq!(same_ticket(&Config::default()), SameTicket::Warn);
    for (word, want) in [
        ("allow", SameTicket::Allow),
        ("WARN", SameTicket::Warn),
        (" refuse ", SameTicket::Refuse),
    ] {
        let cfg = set_key(&Config::default(), "run.same_ticket", word).unwrap();
        assert_eq!(same_ticket(&cfg), want, "{word:?}");
        assert_eq!(
            get_key(&cfg, "run.same_ticket").unwrap().as_deref(),
            Some(want.word())
        );
    }
    assert!(set_key(&Config::default(), "run.same_ticket", "maybe").is_err());
    let read = parse_config("configVersion = 1\n[run]\nsame_ticket = \"refuse\"\n").unwrap();
    assert_eq!(same_ticket(&read), SameTicket::Refuse);
    assert!(parse_config("configVersion = 1\n[run]\nsame_ticket = true\n").is_err());
}

// ---- the earlier-runs file ------------------------------------------------------------------------------------------------------------

fn earlier(i: u32, status: &str) -> Earlier {
    Earlier {
        run_id: format!("01K7B00000000000000000000{i}"),
        status: status.to_string(),
        created_at: format!("2026-12-0{i}T10:00:00Z"),
        target: "s3-only".to_string(),
        stop: (status == "blocked").then(|| "blocked: the tests did not pass".to_string()),
        base_sha: Some("0123456789abcdef0123456789abcdef01234567".to_string()),
        head_sha: (status == "complete")
            .then(|| "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b".to_string()),
        message: (status == "complete").then(|| format!("Run {i} added the login form check.")),
    }
}

#[test]
fn i757_the_earlier_runs_file_holds_the_newest_five_with_their_commits_and_messages() {
    let runs: Vec<Earlier> = (1..=7)
        .map(|i| earlier(i, if i % 2 == 0 { "blocked" } else { "complete" }))
        .collect();
    let file = earlier_runs_file_named(ham_core::ticket::EARLIER_RUNS_FILE, "jira:PROJ-123", &runs);
    assert_eq!(file.name, EARLIER_RUNS_FILE);
    assert_eq!(EARLIER_RUNS_FILE, "earlier-runs.md");
    let text = file.content.clone();
    assert!(text.contains("jira:PROJ-123"), "{text}");
    assert!(text.contains("7 earlier runs"), "{text}");
    for i in 3..=7 {
        assert!(
            text.contains(&format!("01K7B00000000000000000000{i}")),
            "run {i}: {text}"
        );
    }
    for i in 1..=2 {
        assert!(
            !text.contains(&format!("01K7B00000000000000000000{i}")),
            "run {i} is not among the newest five"
        );
    }
    let newest = text.find("01K7B000000000000000000007").unwrap();
    let older = text.find("01K7B000000000000000000006").unwrap();
    assert!(newest < older, "newest first: {text}");
    assert!(text.contains("blocked: the tests did not pass"), "{text}");
    assert!(
        text.contains("0123456789abcdef0123456789abcdef01234567"),
        "{text}"
    );
    assert!(
        text.contains("9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b"),
        "{text}"
    );
    assert!(text.contains("Run 7 added the login form check."), "{text}");
    // The file is an attachment the protocol's own check takes.
    harness_protocol::direct::check_attachments(std::slice::from_ref(&file)).unwrap();
    // An engine's message is worker text: an escape sequence never reaches the file.
    let mut odd = earlier(9, "complete");
    odd.message = Some("done\u{1b}]0;title\u{7} here".to_string());
    let text =
        earlier_runs_file_named(ham_core::ticket::EARLIER_RUNS_FILE, "PROJ-9", &[odd]).content;
    assert!(!text.contains('\u{1b}'), "{text:?}");
}

// ---- the command line and the Runs screen ---------------------------------------------------------------------------------------------

#[test]
fn i757_runs_and_continue_take_ref_and_a_start_takes_a_tracker_and_a_key() {
    use ham_core::command::parse;
    let runs = parse(&["runs", "--ref", "PROJ-123"]).expect("ham runs --ref <key> parses");
    assert!(
        format!("{:?}", runs.command).contains("PROJ-123"),
        "{:?}",
        runs.command
    );
    assert_eq!(
        parse(&runs.to_argv()).unwrap(),
        runs,
        "{:?}",
        runs.to_argv()
    );
    let follow = parse(&["continue", "--ref", "jira:PROJ-123", "Next step"])
        .expect("ham continue --ref <key> parses");
    assert!(
        format!("{:?}", follow.command).contains("PROJ-123"),
        "{:?}",
        follow.command
    );
    assert_eq!(
        parse(&follow.to_argv()).unwrap(),
        follow,
        "{:?}",
        follow.to_argv()
    );
    let start = parse(&[
        "Fix the form",
        "--s3-only",
        "--direct",
        "--ref",
        "jira:PROJ-123",
        "--ref-url",
        "https://tracker.example.com/browse/PROJ-123",
    ])
    .expect("a start with --ref parses");
    assert_eq!(
        parse(&start.to_argv()).unwrap(),
        start,
        "{:?}",
        start.to_argv()
    );
    // A start names the tracker; a continue takes one run id or --ref, not both.
    let e = parse(&["Fix the form", "--s3-only", "--direct", "--ref", "PROJ-123"]).unwrap_err();
    assert!(e.to_string().contains("jira:PROJ-123"), "{e}");
    assert!(
        parse(&[
            "continue",
            "01K7A0000000000000000000A1",
            "--ref",
            "PROJ-1",
            "x"
        ])
        .is_err()
    );
    assert!(parse(&["runs", "--ref", "PROJ 1"]).is_err());
}

#[test]
fn i757_the_runs_screen_takes_ref_and_matches_the_key_exactly() {
    use ham_core::runfilter::{RunRow as ScreenRow, RunsFilter};
    let row = |id: &str, key: Option<&str>| {
        let s: RunSummary = serde_json::from_value(summary(
            id,
            "complete",
            "2026-12-01T10:00:00Z",
            key.map(|k| json!({"kind": "jira", "key": k})),
        ))
        .unwrap();
        ScreenRow::from_summary(&s)
    };
    let rows = [
        row("01K7A0000000000000000000B1", Some("PROJ-123")),
        row("01K7A0000000000000000000B2", Some("PROJ-1234")),
        row("01K7A0000000000000000000B3", None),
    ];
    let mut f = RunsFilter::new();
    f.set_text("ref:PROJ-123");
    assert_eq!(f.visible(&rows), vec![0], "only the exact key");
    f.set_text("ref:jira:proj-123");
    assert_eq!(
        f.visible(&rows),
        vec![0],
        "the tracker and the key, any case"
    );
    f.set_text("ref:linear:PROJ-123");
    assert!(f.visible(&rows).is_empty(), "another tracker");
    f.set_text("ref:PROJ-123 B1");
    assert_eq!(f.visible(&rows), vec![0], "with other words");
}
