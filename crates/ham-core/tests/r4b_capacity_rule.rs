//! Issue 1276: the pure rule of a start that one backend cannot take now. A start refused with 422 `model-quota-zero` (the tokens-per-minute quota of
//! the model is 0 in that account) and a run that ended blocked because EC2 had no free capacity name, on standard error, the other configured backends
//! where the run could start, with the `--backend` to start there. A backend whose model list shows the same model's quota as 0, or lists no such model,
//! is not offered; one whose list could not be read is named as not read. A run that follows another starts where that run is, and the line says so.
//! Nothing here moves a run: the rule only writes lines.
#![allow(clippy::unwrap_used)]

use ham_core::backends::{
    CAPACITY_SENTENCE, ModelRead, Unable, cannot_take_lines, is_capacity_reason, model_read_of,
};
use ham_core::models::{ModelList, ModelQuota, QuotaState, builtin_catalog};

const GLM: &str = "us.zai.glm-5.3";

const QUOTA_CAUSE: &str = "the tokens-per-minute quota of model us.zai.glm-5.3 is 0 in its account";

fn quota() -> Unable {
    Unable::QuotaZero {
        model: GLM.to_string(),
    }
}

fn reads(items: &[(&str, ModelRead)]) -> Vec<(String, ModelRead)> {
    items
        .iter()
        .map(|(a, r)| ((*a).to_string(), r.clone()))
        .collect()
}

#[test]
fn r4b_one_other_backend_that_takes_the_model_is_named_with_its_backend_flag() {
    let lines = cannot_take_lines(
        "work",
        &quota(),
        &reads(&[("spare", ModelRead::Takes)]),
        false,
    );
    assert_eq!(
        lines,
        [format!(
            "ham: backend work cannot take this run now ({QUOTA_CAUSE}); you can start it on spare with --backend spare. Nothing moves a run by itself."
        )]
    );
}

#[test]
fn r4b_two_other_backends_are_named_in_config_order() {
    let lines = cannot_take_lines(
        "work",
        &quota(),
        &reads(&[("spare", ModelRead::Takes), ("third", ModelRead::Takes)]),
        false,
    );
    assert_eq!(
        lines,
        [format!(
            "ham: backend work cannot take this run now ({QUOTA_CAUSE}); you can start it on spare or third with --backend <alias>. Nothing moves a run by itself."
        )]
    );
}

#[test]
fn r4b_a_backend_whose_quota_is_zero_too_is_not_offered() {
    let lines = cannot_take_lines(
        "work",
        &quota(),
        &reads(&[("spare", ModelRead::QuotaZero), ("third", ModelRead::Takes)]),
        false,
    );
    assert_eq!(
        lines,
        [format!(
            "ham: backend work cannot take this run now ({QUOTA_CAUSE}); you can start it on third with --backend third. Nothing moves a run by itself."
        )]
    );
    // When no other backend can take it, the line says why for each and offers no --backend.
    let lines = cannot_take_lines(
        "work",
        &quota(),
        &reads(&[
            ("spare", ModelRead::QuotaZero),
            ("third", ModelRead::Unlisted),
        ]),
        false,
    );
    assert_eq!(
        lines,
        [format!(
            "ham: backend work cannot take this run now ({QUOTA_CAUSE}); no other backend can take it now (spare: the quota of the model is 0 there too; third: its model list does not offer the model). Nothing moves a run by itself."
        )]
    );
    assert!(!lines[0].contains("--backend"), "{lines:?}");
}

#[test]
fn r4b_a_backend_whose_list_was_not_read_is_named_as_not_read() {
    let lines = cannot_take_lines(
        "work",
        &quota(),
        &reads(&[
            ("spare", ModelRead::NotRead("did not answer in time".into())),
            ("third", ModelRead::Takes),
        ]),
        false,
    );
    assert_eq!(
        lines,
        [
            format!(
                "ham: backend work cannot take this run now ({QUOTA_CAUSE}); you can start it on third with --backend third. Nothing moves a run by itself."
            ),
            "ham: could not tell whether backend spare can take this run: its model list was not read (did not answer in time)".to_string(),
        ]
    );
    // Only a backend not read: the line names none to start on, and the backend not read has its own line.
    let lines = cannot_take_lines(
        "work",
        &quota(),
        &reads(&[("spare", ModelRead::NotRead("HTTP 500".into()))]),
        false,
    );
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].ends_with(
            "no other backend can take it now (spare: its model list was not read). Nothing moves a run by itself."
        ),
        "{lines:?}"
    );
    assert!(
        lines[1].contains("backend spare") && lines[1].contains("HTTP 500"),
        "{lines:?}"
    );
}

#[test]
fn r4b_the_capacity_cause_names_ec2_and_offers_every_other_backend() {
    let lines = cannot_take_lines(
        "work",
        &Unable::Capacity,
        &reads(&[("spare", ModelRead::Takes)]),
        false,
    );
    assert_eq!(
        lines,
        [
            "ham: backend work cannot take this run now (EC2 had no free capacity for the machine of --compute instances); you can start it on spare with --backend spare. Nothing moves a run by itself."
        ]
    );
}

#[test]
fn r4b_a_run_that_follows_another_says_it_starts_where_that_run_is() {
    let lines = cannot_take_lines(
        "work",
        &quota(),
        &reads(&[("spare", ModelRead::Takes)]),
        true,
    );
    assert_eq!(
        lines,
        [format!(
            "ham: backend work cannot take this run now ({QUOTA_CAUSE}); a run that follows another (ham continue, --after) starts where that run is, so this one cannot move; a new start without them can go to spare with --backend spare. Nothing moves a run by itself."
        )]
    );
}

#[test]
fn r4b_no_other_backend_gives_no_line() {
    assert!(cannot_take_lines("work", &quota(), &[], false).is_empty());
}

/// The model list of a stage with `state` on the GLM 5.3 rows (`None`: no quota member).
fn list_with(state: Option<QuotaState>) -> ModelList {
    let mut list = builtin_catalog().list();
    for row in &mut list.models {
        if row.id == GLM {
            row.tpm_quota = state.map(|s| ModelQuota {
                code: "L-4A544964".into(),
                account: "111111111111".into(),
                region: "us-east-1".into(),
                state: s,
                value: (s == QuotaState::Available).then_some(1_000),
                reason: (s == QuotaState::Unread).then(|| "throttled".to_string()),
                used: None,
            });
        }
    }
    list
}

#[test]
fn r4b_a_model_list_is_read_for_the_model_and_engine_of_the_run() {
    assert_eq!(
        model_read_of(&list_with(Some(QuotaState::Zero)), GLM, None, None),
        ModelRead::QuotaZero
    );
    // A quota above 0, one the stage could not read (a run is not refused for it) and a list without the member all take the run.
    for s in [Some(QuotaState::Available), Some(QuotaState::Unread), None] {
        assert_eq!(
            model_read_of(&list_with(s), GLM, None, None),
            ModelRead::Takes,
            "{s:?}"
        );
    }
    assert_eq!(
        model_read_of(&list_with(None), "us.example.no-such-model", None, None),
        ModelRead::Unlisted
    );
    // A row that is listed but not selectable does not take the run either.
    let mut list = list_with(None);
    for row in &mut list.models {
        if row.id == GLM {
            row.selectable = false;
        }
    }
    assert_eq!(model_read_of(&list, GLM, None, None), ModelRead::Unlisted);
    // Review of issue 1276: the row must be of the run's engine. Every GLM 5.3 row moved to another engine takes a run on that engine only.
    let other = harness_protocol::common::Engine::new("other-engine").unwrap();
    let mut list = list_with(Some(QuotaState::Zero));
    for row in &mut list.models {
        if row.id == GLM {
            row.engine = Some(other);
        }
    }
    assert_eq!(model_read_of(&list, GLM, None, None), ModelRead::Unlisted);
    assert_eq!(
        model_read_of(&list, GLM, Some(other), None),
        ModelRead::QuotaZero
    );
    for row in &mut list.models {
        row.tpm_quota = None;
    }
    assert_eq!(
        model_read_of(&list, GLM, Some(other), None),
        ModelRead::Takes
    );
}

#[test]
fn r4b_the_capacity_sentence_is_the_first_sentence_of_the_blocked_reason_the_service_writes() {
    // The reason run-session writes for a start that found no EC2 capacity (`CAPACITY_REASON`), read from its source: the client knows the run's
    // reason only as text, so its first sentence must stay the client's sentence.
    let source = include_str!("../../run-session/src/finalize.rs");
    let line = source
        .lines()
        .find(|l| l.starts_with("pub const CAPACITY_REASON: &str = "))
        .expect("run-session defines CAPACITY_REASON on one line");
    let value = line
        .trim_start_matches("pub const CAPACITY_REASON: &str = \"")
        .trim_end_matches("\";");
    assert!(value.starts_with(CAPACITY_SENTENCE), "{value}");
    assert!(is_capacity_reason(value));
    assert!(is_capacity_reason(&format!(
        "blocked: {value} The service said: x"
    )));
    assert!(!is_capacity_reason(
        "the session ended before any work was saved"
    ));
}

/// Issue 1276: the capacity case reads no model list, so what it knows of the other backends is the health the view holds. A
/// backend whose health is `Down` or `SignedOut` is named as not reachable and not offered; the others are offered, and no call is made.
#[test]
fn r4b_the_capacity_case_names_a_down_or_signed_out_backend_as_not_reachable() {
    use ham_core::backends::{BackendInfo, BackendView, Health, capacity_reads};
    let info = |alias: &str, health: Health| BackendInfo {
        alias: alias.into(),
        health,
        version: None,
        stale: false,
        customer_content: false,
        profile: None,
    };
    let view = BackendView {
        backends: vec![
            info("work", Health::Up),
            info("spare", Health::Up),
            info("lab", Health::Down("connection refused".into())),
            info(
                "old",
                Health::SignedOut {
                    fix: "the sign-in has lapsed; sign in again".into(),
                },
            ),
            info("slow", Health::Slow),
        ],
    };
    let others = capacity_reads(&view, "work");
    assert_eq!(
        others.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(),
        ["spare", "lab", "old", "slow"]
    );
    let lines = cannot_take_lines("work", &Unable::Capacity, &others, false);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(
        lines[0].contains("you can start it on spare or slow with --backend <alias>"),
        "{lines:?}"
    );
    assert!(
        lines[1]
            == "ham: backend lab is not reachable now, so it cannot take this run: connection refused",
        "{lines:?}"
    );
    assert!(
        lines[2]
            == "ham: backend old is not reachable now, so it cannot take this run: the sign-in has lapsed; sign in again",
        "{lines:?}"
    );
    // Every other backend down: none can take it, and each says why.
    let view = BackendView {
        backends: vec![
            info("work", Health::Up),
            info("lab", Health::Down("connection refused".into())),
        ],
    };
    let lines = cannot_take_lines(
        "work",
        &Unable::Capacity,
        &capacity_reads(&view, "work"),
        false,
    );
    assert!(
        lines[0].ends_with("no other backend can take it now (lab: it is not reachable now). Nothing moves a run by itself."),
        "{lines:?}"
    );
}
