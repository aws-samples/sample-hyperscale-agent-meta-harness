//! Issue 1283: the words `ham doctor` prints and the terminal app shows for the limits that can stop work. Each names the limit, its measured use and
//! where both come from; a value the stage did not read is named unread with its reason; every line is advice (it never fails), and the warning of
//! a throttled run names the run, its model and the count and fits one row of an 80-column terminal. Stand-in answers only.
#![allow(clippy::unwrap_used)]

use ham_core::limits::{
    QUOTA_USE_CHECK, SESSION_LIMITS_CHECK, THROTTLED_RUNS_CHECK, limits_lines, quota_use_line,
    throttle_banner,
};
use harness_protocol::api::v1::ModelList;
use harness_protocol::limits::{LimitsResponse, ThrottledRun};
use serde_json::{Value, json};

const ACCOUNT: &str = "123456789012";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const RUN: &str = "01M9HJ4MXA2C2HD88HD7G2MC0K";

fn row(id: &str, name: &str, quota: Value) -> Value {
    json!({"id": id, "name": name, "vendor": "x", "alias": id, "protocol": "converse", "region": "us-east-1",
           "contextTokens": 1000, "maxOutputTokens": 100, "selectable": true, "default": false, "tpmQuota": quota})
}

fn quota(code: &str, value: u64, used: Option<Value>) -> Value {
    let mut q = json!({"code": code, "account": ACCOUNT, "region": "us-east-1", "state": "available", "value": value});
    if let Some(u) = used {
        q["use"] = u;
    }
    q
}

fn source(model: &str) -> String {
    format!(
        "CloudWatch AWS/Bedrock EstimatedTPMQuotaUsage (ModelId {model}), highest minute of the last 15 min, us-east-1, account {ACCOUNT}"
    )
}

fn list(rows: Vec<Value>) -> ModelList {
    serde_json::from_value(json!({"default": OPUS, "models": rows})).unwrap()
}

#[test]
fn i1283_the_quota_use_line_names_each_quota_its_measured_use_and_both_sources() {
    let l = list(vec![
        row(
            OPUS,
            "Claude Opus 5.5",
            quota(
                "L-A4430697",
                2_000_000,
                Some(json!({"state": "read", "tokensPerMinute": 1_500_000u64,
            "windowMinutes": 15, "source": source(OPUS)})),
            ),
        ),
        row(
            "us.zai.glm-5.3",
            "GLM 5.3",
            quota(
                "L-4A544964",
                1_000_000,
                Some(json!({"state": "unread", "windowMinutes": 15,
            "source": source("us.zai.glm-5.3"), "reason": "CloudWatch refused the read (AccessDenied)"})),
            ),
        ),
    ]);
    let line =
        quota_use_line(&l).expect("TRIGGER PRESENT: a quota with a measured use gives the line");
    assert_eq!(line.name, QUOTA_USE_CHECK);
    // The quota, the use, the room left and the source of each.
    for word in [
        "Claude Opus 5.5",
        "1.5M",
        "2M",
        "75%",
        "L-A4430697",
        "Service Quotas",
        "EstimatedTPMQuotaUsage",
        ACCOUNT,
    ] {
        assert!(
            line.detail.contains(word),
            "the line names {word}: {}",
            line.detail
        );
    }
    // The unread use is unread with its reason; its quota is still named.
    for word in ["GLM 5.3", "use not read", "AccessDenied"] {
        assert!(
            line.detail.contains(word),
            "the line names {word}: {}",
            line.detail
        );
    }
    assert!(line.warn, "an unread use is advice");
    // A list where every use was read under the quota passes; no use at all gives no line.
    let fine = list(vec![row(
        OPUS,
        "Claude Opus 5.5",
        quota(
            "L-A4430697",
            2_000_000,
            Some(json!({"state": "read",
        "tokensPerMinute": 40_000u64, "windowMinutes": 15, "source": source(OPUS)})),
        ),
    )]);
    let l2 = quota_use_line(&fine).unwrap();
    assert!(!l2.warn, "{}", l2.detail);
    assert!(l2.detail.contains("2%"), "{}", l2.detail);
    assert_eq!(
        quota_use_line(&list(vec![row(
            OPUS,
            "Claude Opus 5.5",
            quota("L-A4430697", 2_000_000, None)
        )])),
        None
    );
}

/// Issue 1283: the share of the quota that the measured use is, is information. No share of it is a warning: the
/// brief names the first throttled retry as the only signal, and no measurement backs another number. Only a use that was not read is a WARN.
#[test]
fn dnew_r48fix_a_measured_share_of_the_quota_is_information_and_never_a_warning() {
    for (used, share) in [
        (1_600_000u64, "80%"),
        (2_000_000, "100%"),
        (2_400_000, "120%"),
    ] {
        let near = list(vec![row(
            OPUS,
            "Claude Opus 5.5",
            quota(
                "L-A4430697",
                2_000_000,
                Some(json!({"state": "read",
            "tokensPerMinute": used, "windowMinutes": 15, "source": source(OPUS)})),
            ),
        )]);
        let line = quota_use_line(&near).unwrap();
        assert!(!line.warn, "a share is no warning: {}", line.detail);
        assert!(line.detail.contains(share), "{}", line.detail);
    }
}

fn limits(v: Value) -> LimitsResponse {
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1283_the_session_limits_line_names_each_limit_the_count_in_use_and_their_sources() {
    let a = limits(json!({"limits": [
        {"kind": "sessions", "service": "bedrock-agentcore", "code": "L-3E5722B2", "account": ACCOUNT, "region": "us-west-2",
         "state": "read", "value": 5000, "inUse": {"state": "read", "count": 3,
         "source": "CloudWatch AWS/Bedrock-AgentCore ActiveSessionCount (Service AgentCore.Runtime), highest minute of the last 5 min"}},
        {"kind": "session-starts", "service": "bedrock-agentcore", "code": "L-8EE2AEA2", "account": ACCOUNT,
         "region": "us-west-2", "state": "unread", "reason": "Service Quotas asked to slow down (too many requests at once); wait a minute, then try again"}
    ], "throttled": []}));
    let lines = limits_lines(&a);
    let s = lines
        .iter()
        .find(|l| l.name == SESSION_LIMITS_CHECK)
        .expect("TRIGGER PRESENT: the session limits line");
    for word in [
        "3 of 5000",
        "runs at once",
        "L-3E5722B2",
        "bedrock-agentcore",
        "ActiveSessionCount",
        ACCOUNT,
        "us-west-2",
        "L-8EE2AEA2",
        "not read",
        "Service Quotas asked to slow down",
    ] {
        assert!(
            s.detail.contains(word),
            "the line names {word}: {}",
            s.detail
        );
    }
    assert!(s.warn, "an unread limit is advice: {}", s.detail);
    // No throttled run: the throttled-runs line passes and says so.
    let t = lines
        .iter()
        .find(|l| l.name == THROTTLED_RUNS_CHECK)
        .unwrap();
    assert!(
        !t.warn && t.detail.contains("no active run"),
        "{}",
        t.detail
    );
}

fn throttled(n: u32) -> ThrottledRun {
    ThrottledRun {
        run_id: RUN.into(),
        model: Some(OPUS.into()),
        retries: n,
        session: Some(1),
        last_at: "2026-12-11T05:03:00Z".into(),
    }
}

#[test]
fn i1283_a_throttled_run_is_named_with_its_model_and_count_from_the_first_retry() {
    let a = LimitsResponse {
        updating: false,
        limits: vec![],
        throttled: vec![throttled(1)],
        partial: false,
    };
    let lines = limits_lines(&a);
    let t = lines
        .iter()
        .find(|l| l.name == THROTTLED_RUNS_CHECK)
        .unwrap();
    assert!(t.warn, "one throttled retry is the warning: {}", t.detail);
    for word in [RUN, "Claude Opus 5.5", "1 throttled retry", "session 1"] {
        assert!(
            t.detail.contains(word),
            "the line names {word}: {}",
            t.detail
        );
    }
    // The banner of the terminal app: one row of at most 80 columns that names the run, the model and the count.
    let b = throttle_banner(&a.throttled, 80).expect("a throttled run gives the banner");
    assert!(b.chars().count() <= 80, "{b}");
    for word in ["throttled", &RUN[..8], "Claude Opus 5.5", "1"] {
        assert!(b.contains(word), "the banner names {word}: {b}");
    }
    let two = vec![
        throttled(3),
        ThrottledRun {
            run_id: "01M9HJ4MXA2C2HD88HD7G2ZZZZ".into(),
            ..throttled(2)
        },
    ];
    let b = throttle_banner(&two, 80).unwrap();
    assert!(b.contains("2 runs") && b.chars().count() <= 80, "{b}");
    assert_eq!(throttle_banner(&[], 80), None);
    // On a narrow row the banner is cut, never wrapped.
    assert!(throttle_banner(&a.throttled, 20).unwrap().chars().count() <= 20);
}

#[test]
fn i1283_an_empty_answer_names_nothing_it_did_not_read() {
    let lines = limits_lines(&LimitsResponse::default());
    assert!(
        lines.iter().all(|l| l.name != SESSION_LIMITS_CHECK),
        "no limit read, no session line: {lines:?}"
    );
    // A stage that reads nothing and holds no throttled run says nothing: the doctor of such a stage prints what it printed.
    assert!(lines.is_empty(), "{lines:?}");
    let partial = limits_lines(&LimitsResponse {
        updating: false,
        limits: vec![],
        throttled: vec![],
        partial: true,
    });
    let t = partial
        .iter()
        .find(|l| l.name == THROTTLED_RUNS_CHECK)
        .unwrap();
    assert!(
        t.warn && t.detail.contains("not every active run was read"),
        "{}",
        t.detail
    );
}

/// Issue 1283: a limit names the period Service Quotas answered for its quota, never one the kind assumes, and a unit
/// `None` (a plain count) adds no word. A limit without a period names none.
#[test]
fn dnew_r48fix_a_limit_names_the_period_its_quota_answered() {
    use ham_core::limits::limit_words;
    let one = |period: Value, unit: Value| {
        let mut l = json!({"kind": "session-starts", "service": "bedrock-agentcore", "code": "L-8EE2AEA2", "account": ACCOUNT,
            "region": "us-west-2", "state": "read", "value": 25});
        if !period.is_null() {
            l["period"] = period;
        }
        if !unit.is_null() {
            l["unit"] = unit;
        }
        let a = limits(json!({"limits": [l], "throttled": []}));
        limit_words(&a.limits[0])
    };
    let second = one(json!({"value": 1, "unit": "second"}), json!("None"));
    assert!(second.contains("per second: limit 25 ("), "{second}");
    assert!(
        !second.contains("minute") && !second.contains("None"),
        "{second}"
    );
    let five = one(json!({"value": 5, "unit": "minute"}), Value::Null);
    assert!(five.contains("per 5 minutes: limit 25 ("), "{five}");
    let bare = one(Value::Null, Value::Null);
    assert!(
        !bare.contains(" per ") && bare.contains(": limit 25 ("),
        "{bare}"
    );
    let counted = one(Value::Null, json!("Count"));
    assert!(counted.contains("limit 25 ("), "{counted}");
}

/// Issue 1283: GetServiceQuota answers the active session workloads, `L-3E5722B2`, with the unit `Count`, which names no unit of its own
/// (a plain count, as `None` does), so the line reads `3 of 5000` and never `3 of 5000 Count`. The limit is the one the stage records from
/// that answer.
#[test]
fn i1283_a_limit_whose_quota_answers_the_unit_count_adds_no_word() {
    let a = limits(json!({"limits": [
        {"kind": "sessions", "service": "bedrock-agentcore", "code": "L-3E5722B2", "account": ACCOUNT, "region": "us-west-2",
         "state": "read", "value": 5000, "unit": "Count", "inUse": {"state": "read", "count": 3,
         "source": "CloudWatch AWS/Bedrock-AgentCore ActiveSessionCount (Service AgentCore.Runtime), highest minute of the last 5 min"}}
    ], "throttled": []}));
    let words = ham_core::limits::limit_words(&a.limits[0]);
    assert!(words.contains(": 3 of 5000 ("), "{words}");
    assert!(!words.contains("5000 Count"), "{words}");
    let s = limits_lines(&a)
        .into_iter()
        .find(|l| l.name == SESSION_LIMITS_CHECK)
        .expect("the session limits line");
    assert!(
        s.detail.contains("3 of 5000 (") && !s.detail.contains("5000 Count"),
        "{}",
        s.detail
    );
}
