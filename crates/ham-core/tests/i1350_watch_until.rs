//! Issue 1350: the pure part of `ham watch --session <name> --until <kind>[,<kind>...] [--no-progress-after <minutes>]`. `--until` reads
//! like `--oldest` over the outstanding transitions whose kind it names or whose notice is a blocker; it takes one or more kind words
//! separated by commas, and an unknown word, `no_progress` without a threshold, and `--until` beside `--once`, `--oldest` or `--ack` are
//! usage errors. `--no-progress-after <minutes>` takes 1 to 1,440. A harness `run.waiting` of kind `artifact-ready` gives the transition
//! `artifact_ready` (its id is the event's id); an agent-authority copy gives none, and neither does a payload that fails the checks. The
//! notice of `artifact_ready` is `ready` and says that the head is stored, that this is no delivery and that the run's own checks decide.
#![allow(clippy::unwrap_used)]

use ham_core::command::parse;
use ham_core::session_watch::transitions;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const READY: &str = "01M5A2R7K3000000000000000R";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const ACK: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N:01M5A2R7K3000000000000000R";

/// The owner of the test summaries: an STS role ARN whose account field is built at run time, so the file holds no account number.
fn owner() -> String {
    format!("arn:aws:sts::{}:assumed-role/Admin/me", "0".repeat(12))
}

fn usage(args: &[&str]) -> String {
    let e = parse(args).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

fn summary() -> RunSummary {
    serde_json::from_value(json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-16T10:00:00Z", "ownerPrincipalArn": owner(),
        "watchSession": "s1"
    }))
    .unwrap()
}

fn event(id: &str, authority: Authority, value: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id.into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: 0,
        ts: "2026-12-16T10:30:00Z".into(),
        event_type: EventType::RunWaiting,
        authority,
        payload: Payload::Inline { value },
    }
}

fn ready_payload() -> Value {
    json!({"kind": "artifact-ready", "session": 2, "headSha": HEAD, "source": "final",
        "object": format!("runs/{RUN}/agents/direct/turns/2/bundle"), "sha256": "ab".repeat(32), "versionId": "v-7"})
}

#[test]
fn i1350_until_parses_and_round_trips_through_the_argv() {
    for args in [
        vec!["watch", "--session", "s1", "--until", "artifact_ready"],
        vec![
            "watch",
            "--session",
            "s1",
            "--until",
            "artifact_ready,complete",
        ],
        vec![
            "watch",
            "--session",
            "s1",
            "--until",
            "complete",
            "--heartbeat",
            "5",
            "--stale-after",
            "30",
        ],
        vec![
            "watch",
            "--session",
            "s1",
            "--until",
            "no_progress",
            "--no-progress-after",
            "2",
        ],
        vec!["watch", "--session", "s1", "--no-progress-after", "1440"],
        vec![
            "watch",
            "--session",
            "s1",
            "--once",
            "--no-progress-after",
            "1",
        ],
    ] {
        let inv = parse(&args).unwrap_or_else(|e| panic!("TRIGGER: {args:?} parses: {e}"));
        let argv = inv.to_argv();
        assert_eq!(parse(&argv).unwrap(), inv, "{argv:?}");
        assert_eq!(
            ham_core::registry::effects_of(&inv.command),
            ham_core::registry::Effects::NONE,
            "{args:?} only reads"
        );
    }
}

#[test]
fn i1350_until_refuses_an_unknown_word_and_lists_the_words() {
    for bad in ["artifact", "", "complete,", "complete,,lost", "COMPLETE"] {
        let e = usage(&["watch", "--session", "s1", "--until", bad]);
        assert!(e.contains("--until"), "TRIGGER: {bad:?}: {e}");
        for w in [
            "artifact_ready",
            "no_progress",
            "complete",
            "blocked",
            "waiting",
        ] {
            assert!(e.contains(w), "{bad:?}: the error lists {w}: {e}");
        }
    }
}

#[test]
fn i1350_until_beside_once_oldest_or_ack_is_a_usage_error() {
    for (args, words) in [
        (
            vec!["watch", "--session", "s1", "--until", "complete", "--once"],
            ["--until", "--once"],
        ),
        (
            vec![
                "watch",
                "--session",
                "s1",
                "--until",
                "complete",
                "--oldest",
            ],
            ["--until", "--oldest"],
        ),
        (
            vec![
                "watch",
                "--session",
                "s1",
                "--until",
                "complete",
                "--ack",
                ACK,
            ],
            ["--until", "--ack"],
        ),
        (
            vec![
                "watch",
                "--session",
                "s1",
                "--until",
                "complete",
                "--until",
                "lost",
            ],
            ["--until", "twice"],
        ),
        (
            vec!["watch", "--until", "complete"],
            ["--until", "--session"],
        ),
        (
            vec!["watch", "--no-progress-after", "5"],
            ["--no-progress-after", "--session"],
        ),
    ] {
        let e = usage(&args);
        for w in words {
            assert!(e.contains(w), "TRIGGER: {args:?}: {e}");
        }
    }
}

#[test]
fn i1350_no_progress_needs_a_threshold_and_the_threshold_is_bounded() {
    let e = usage(&["watch", "--session", "s1", "--until", "no_progress"]);
    assert!(
        e.contains("no_progress needs a threshold: pass --no-progress-after <minutes> or set run.watch_no_progress_after_minutes"),
        "TRIGGER: {e}"
    );
    let e = usage(&[
        "watch",
        "--session",
        "s1",
        "--until",
        "artifact_ready,no_progress",
    ]);
    assert!(e.contains("no_progress needs a threshold"), "{e}");
    for bad in ["0", "1441", "-1", "two", "1.5"] {
        let e = usage(&["watch", "--session", "s1", "--no-progress-after", bad]);
        assert!(
            e.contains("--no-progress-after") && e.contains("1440"),
            "{bad}: {e}"
        );
    }
    let e = usage(&[
        "watch",
        "--session",
        "s1",
        "--ack",
        ACK,
        "--no-progress-after",
        "5",
    ]);
    assert!(e.contains("--ack"), "{e}");
}

#[test]
fn i1350_the_help_names_the_forms() {
    let text = ham_core::help::command_text("watch").unwrap();
    assert!(
        text.contains(
            "ham watch --session <name> --until <kind>[,<kind>...] [--no-progress-after <minutes>]"
        ),
        "TRIGGER: {text}"
    );
}

#[test]
fn i1350_a_harness_artifact_ready_event_is_a_ready_transition_and_an_agent_copy_is_none() {
    let events = vec![event(READY, Authority::Harness, ready_payload())];
    let all = transitions(&summary(), &events, true);
    let t = all
        .iter()
        .find(|t| t.kind.word() == "artifact_ready")
        .unwrap_or_else(|| panic!("TRIGGER: an artifact_ready transition: {all:?}"));
    assert_eq!(t.transition_id, READY);
    assert_eq!(t.next, format!("ham pull {RUN} --snapshot"));
    let v = t.json_at("s1", None, false);
    assert_eq!(v["transition"]["kind"], json!("artifact_ready"), "{v}");
    assert_eq!(
        v["transition"]["notice"]["readiness"],
        json!("ready"),
        "{v}"
    );
    assert_eq!(
        v["transition"]["artifact"],
        json!({"session": 2, "headSha": HEAD, "source": "final",
            "object": format!("runs/{RUN}/agents/direct/turns/2/bundle"), "sha256": "ab".repeat(32), "versionId": "v-7"}),
        "{v}"
    );
    let reason = t.reason.as_deref().unwrap();
    assert_eq!(reason, "session 2 stored head 9d2f1a7c4b8e (final bundle)");
    let text = t.notice(false).text;
    for w in ["stored", "no delivery", "checks", HEAD] {
        assert!(text.contains(w), "the notice says {w}: {text}");
    }
    for w in ["verified", "tested"] {
        assert!(!text.to_lowercase().contains(w), "{text}");
    }
    let plain = t.plain_at("s1", None, false);
    assert!(
        plain.contains("artifact_ready") && plain.contains("ready:"),
        "{plain}"
    );
    // An agent-authority copy is no artifact (root invariant 4).
    let agent = vec![event(READY, Authority::Agent, ready_payload())];
    assert!(transitions(&summary(), &agent, true).is_empty());
}

#[test]
fn i1350_a_payload_that_fails_the_checks_is_no_artifact() {
    let good = transitions(
        &summary(),
        &[event(READY, Authority::Harness, ready_payload())],
        true,
    );
    assert_eq!(
        good.len(),
        1,
        "TRIGGER: the good payload is one transition: {good:?}"
    );
    let edits: [(&str, Value); 7] = [
        ("headSha", json!("9d2f1a7c")),
        ("headSha", json!(HEAD.to_uppercase().replace('D', "Z"))),
        (
            "object",
            json!("runs/01M5A2R7K3000000000000ZZ/agents/direct/turns/2/bundle"),
        ),
        ("object", json!("s3://bucket/runs/x")),
        ("sha256", json!("abc")),
        ("source", json!("somewhere")),
        ("kind", json!("artifact-later")),
    ];
    for (k, v) in edits {
        let mut p = ready_payload();
        p[k] = v.clone();
        let got = transitions(&summary(), &[event(READY, Authority::Harness, p)], true);
        assert!(got.is_empty(), "{k} = {v} is no artifact: {got:?}");
    }
    // The digest and the version are optional; the snapshot names the last saved copy.
    let mut p = ready_payload();
    p.as_object_mut().unwrap().remove("sha256");
    p.as_object_mut().unwrap().remove("versionId");
    p["source"] = json!("snapshot");
    p["object"] = json!(format!("runs/{RUN}/agents/direct/turns/2/snapshot.bundle"));
    let got = transitions(&summary(), &[event(READY, Authority::Harness, p)], true);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(
        got[0].reason.as_deref(),
        Some("session 2 stored head 9d2f1a7c4b8e (last saved copy)")
    );
    let v = got[0].json_at("s1", None, false);
    assert!(v["transition"]["artifact"].get("sha256").is_none(), "{v}");
}

fn with_progress(age_s: u64, silent: Option<&str>) -> RunSummary {
    let mut v = serde_json::to_value(summary()).unwrap();
    v["progress"] = json!({"eventId": READY, "ageS": age_s});
    if let Some(at) = silent {
        v["sessionSilentSince"] = json!(at);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1350_no_progress_comes_only_with_a_threshold_and_an_old_enough_event() {
    use ham_core::session_watch::{Kind, Readiness, progress_transition};
    use std::time::Duration;
    let s = with_progress(1_260, None);
    assert!(
        progress_transition(&s, None).is_none(),
        "no threshold, no transition"
    );
    assert!(progress_transition(&s, Some(Duration::from_secs(1_261))).is_none());
    let t = progress_transition(&s, Some(Duration::from_secs(1_260))).unwrap();
    assert_eq!(
        (t.kind, t.transition_id.as_str()),
        (Kind::NoProgress, READY)
    );
    assert_eq!(
        t.reason.as_deref(),
        Some("no event from the run's session for 21 min")
    );
    assert_eq!(t.next, format!("ham watch {RUN}"));
    let n = t.notice(false);
    assert_eq!(n.readiness, Readiness::Blocker);
    for w in ["quiet is no loss", "long command"] {
        assert!(n.text.contains(w), "{}", n.text);
    }
    for w in ["lost", "verified", "tested"] {
        assert!(!n.text.contains(w), "the notice never says {w}: {}", n.text);
    }
    let v = t.json_at("s1", None, false);
    assert_eq!(v["transition"]["kind"], json!("no_progress"));
    assert_eq!(
        v["transition"]["progress"],
        json!({"eventId": READY, "ageS": 1_260}),
        "{v}"
    );
    assert!(v["transition"].get("sessionSilentSince").is_none(), "{v}");
    // Beside the stage's own word that the session is silent: both are said, and still no loss.
    let s = with_progress(4_000, Some("2026-12-16T09:05:00Z"));
    let t = progress_transition(&s, Some(Duration::from_secs(60))).unwrap();
    assert_eq!(
        t.reason.as_deref(),
        Some(
            "no event from the run's session for 66 min; the stage calls the session silent since 09:05 UTC"
        )
    );
    let v = t.json_at("s1", None, false);
    assert_eq!(
        v["transition"]["sessionSilentSince"],
        json!("2026-12-16T09:05:00Z"),
        "{v}"
    );
    assert!(!t.notice(false).text.contains("lost"));
    // A summary without the member gives nothing, whatever the threshold.
    assert!(progress_transition(&summary(), Some(Duration::from_secs(60))).is_none());
    let plain = t.plain_at("s1", None, false);
    assert!(
        plain.contains("no_progress") && plain.contains("blocker:"),
        "{plain}"
    );
}

#[test]
fn i1350_every_kind_has_its_word_and_the_words_read_back() {
    use ham_core::session_watch::Kind;
    assert_eq!(Kind::ALL.len(), 13);
    for k in Kind::ALL {
        assert_eq!(Kind::of_word(k.word()), Some(k));
    }
    assert_eq!(Kind::of_word("artifact_ready"), Some(Kind::ArtifactReady));
    assert_eq!(Kind::of_word("no_progress"), Some(Kind::NoProgress));
    assert_eq!(Kind::of_word("artifact-ready"), None);
}

#[test]
fn i1350_the_payload_parse_is_harness_only_and_checks_each_member() {
    use ham_core::artifact_ready::{ArtifactReady, KIND};
    let e = event(READY, Authority::Harness, ready_payload());
    let a = ArtifactReady::parse(&e).unwrap();
    assert_eq!(
        (a.kind.as_str(), a.session, a.head_sha.as_str()),
        (KIND, 2, HEAD)
    );
    assert_eq!(a.short_head(), "9d2f1a7c4b8e");
    assert_eq!(a.source_words(), "final bundle");
    assert_eq!(a.version_id.as_deref(), Some("v-7"));
    assert!(ArtifactReady::parse(&event(READY, Authority::Agent, ready_payload())).is_none());
    let mut other = e.clone();
    other.event_type = EventType::TurnProgress;
    assert!(ArtifactReady::parse(&other).is_none());
    let mut claim = e.clone();
    claim.payload = Payload::ClaimCheck {
        s3_uri: "s3://b/runs/x".into(),
        sha256: "ab".repeat(32),
        size_bytes: 1,
    };
    assert!(ArtifactReady::parse(&claim).is_none());
    for (k, v) in [
        ("object", json!(format!("runs/{RUN}/"))),
        ("object", json!(format!("runs/{RUN}/../other"))),
        ("session", json!("two")),
        ("headSha", json!(HEAD.to_uppercase())),
    ] {
        let mut p = ready_payload();
        p[k] = v.clone();
        assert!(
            ArtifactReady::parse(&event(READY, Authority::Harness, p)).is_none(),
            "{k} = {v}"
        );
    }
}

#[test]
fn i1350_the_run_view_and_the_conversation_show_nothing_for_the_event() {
    use ham_core::chat::{ChatInputs, ChatModel};
    use ham_core::state::RunState;
    // The view after the event is the view after a `run.waiting` of a kind no reader knows: one more event, and nothing else.
    let mut plain = RunState::new(RUN);
    let mut with = RunState::new(RUN);
    with.apply(event(READY, Authority::Harness, ready_payload()));
    plain.apply(event(READY, Authority::Harness, json!({"kind": "other"})));
    assert_eq!(format!("{:?}", with.view()), format!("{:?}", plain.view()));
    let chat = ChatModel::from_progress_feed(&with, &ChatInputs::default());
    assert!(chat.blocks.is_empty(), "{:?}", chat.blocks);
    // No reader of an older kind reads the event.
    let e = event(READY, Authority::Harness, ready_payload());
    assert_eq!(ham_core::lost_session::SessionLost::parse(&e), None);
    assert_eq!(ham_core::session_end::SessionEnded::parse(&e), None);
    assert_eq!(ham_core::cancel_note::CancelNote::parse(&e), None);
    assert_eq!(ham_core::secret_repair::SecretRepair::parse(&e), None);
}
