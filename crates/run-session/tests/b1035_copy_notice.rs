//! The card of a run that is delivered from a saved copy of the work tree says which files of that copy differ from the engine's
//! last commit.
//!
//! Found by a non-author's reading of a lost OpenCode run on release 5.42. Its card read "no heartbeat for 600 s. The work is the last
//! saved snapshot, taken at 2026-12-01 10:19 UTC. The run used 3 sessions." The delivered copy came from the middle of an edit, and
//! nothing named a file.
//!
//! The packager compares the copy with the engine's last commit and answers with the member `copyDiffers`, beside the members of the
//! `delivery.ready` payload. `finalize` makes one sentence of it, directly behind the plan's detail (the cause and the sentence about
//! the copy): the exact count, the first names as far as the limit of a detail leaves room once every other part has its place, how
//! many more there are, and where the list stands. A sentence that has no room in its shortest form is left out whole, and no other
//! part of the detail gives way to a name. An answer without the member (an earlier packager) gives the detail of before, and so
//! does a run that is delivered from its final bundle.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::common::Engine;
use harness_protocol::direct::{DirectOutcome, MAX_DIRECT_DETAIL_CHARS};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const PROMPT: &str = "Write the kata's modules with their tests";
const COPY: &str = "3333333333333333333333333333333333333333";
const LAST: &str = "979aa31c0ffee0123456789abcdef0123456789a";
const LOST: &str =
    "no heartbeat for 600 s. The work is the last saved snapshot, taken at 2026-10-13 18:50 UTC.";
const LIST: &str = "(the list is in EVIDENCE.md of the zip)";
const WORKFLOW_NOTICE: &str = "The zip holds a workflow file (.github/workflows/ci.yml); it runs only if the code is pushed to a git host that runs such files.";

/// The two engines: the engine, its profile name and the name its sentences use.
fn engines() -> [(Engine, &'static str, &'static str); 2] {
    [
        (Engine::CLINE, "cline", "Cline"),
        (Engine::OPENCODE, "opencode", "OpenCode"),
    ]
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A run of the engine named `profile` whose session started 662 seconds before the plan is made, as `start-session` records it.
async fn started(
    engine: Engine,
    profile: &str,
    target: harness_protocol::target::RunTarget,
) -> Mem {
    let mem = Mem::default();
    if profile == "cline" {
        mem.seed(target, PROMPT, MODEL);
    } else {
        mem.seed_with_members(target, PROMPT, MODEL, json!({"engine": profile}));
        mem.set_run_engine(engine);
    }
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.0
        .turns
        .lock()
        .unwrap()
        .get_mut(&("direct".to_string(), 1))
        .unwrap()
        .started_at_ms = Some(T0 - 662 * 1000);
    mem
}

/// The plan of a run whose session was lost and that saved a copy: the copy is delivered.
async fn lost_plan(mem: &Mem) -> Value {
    mem.put_snapshot(COPY);
    let p = call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": {}, "failure": {"Error": "States.Timeout"}}}),
    )
    .await
    .unwrap();
    assert_eq!(
        p["headSource"], "snapshot",
        "TRIGGER PRESENT: the run is delivered from a saved copy: {p}"
    );
    assert_eq!(p["detail"], LOST);
    p
}

/// The packager's answer: the members of `delivery.ready`, and `copy` as the member `copyDiffers` when there is one.
fn packaged(copy: Option<Value>) -> Value {
    let mut answer = json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096});
    if let Some(c) = copy {
        answer["copyDiffers"] = c;
    }
    answer
}

/// The validator's answer for a zip that holds a workflow file: `finalize` ends the detail with the notice about it.
fn workflow_finding() -> Value {
    json!({"pass": true, "findings": [
        {"rule": "workflow-file", "path": ".github/workflows/ci.yml", "detail": "the zip holds a workflow file"}]})
}

/// What the packager answers for the copy of the finding: three files differ from the engine's last commit.
fn three_files() -> Value {
    json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 3,
        "names": ["kata/dedupe.py", "kata/digits.py", "kata/rle.py"]})
}

fn event(mem: &Mem, kind: &str) -> Value {
    mem.events()
        .into_iter()
        .find(|(t, _)| t == kind)
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("{kind}"))
}

async fn finalize_with(mem: &Mem, plan: &Value, validated: Value, packaged: Value) -> Value {
    mem.clear_events();
    call(
        mem,
        json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": validated,
            "packaged": packaged, "prLink": {}, "prFailure": {}}),
    )
    .await
    .unwrap();
    event(mem, "run.completed")
}

async fn finalize(mem: &Mem, plan: &Value, copy: Option<Value>) -> Value {
    finalize_with(mem, plan, json!({"pass": true}), packaged(copy)).await
}

fn detail(card: &Value) -> &str {
    card["detail"].as_str().unwrap()
}

// ---- the card of the finding -----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_the_card_of_a_lost_run_names_the_files_that_differ_from_the_engines_last_commit() {
    for (engine, profile, name) in engines() {
        let mem = started(engine, profile, repo_target()).await;
        let mut p = lost_plan(&mem).await;
        // The run of the finding lost three sessions in a row.
        p["sessions"] = json!(3);
        let card = finalize(&mem, &p, Some(three_files())).await;
        assert_eq!(
            detail(&card),
            format!(
                "{LOST} 3 files of this copy differ from {name}'s last commit 979aa31: kata/dedupe.py, kata/digits.py, kata/rle.py {LIST}. The run used 3 sessions."
            ),
            "{profile}"
        );
        // The label is the plan's, and it is the label the rule gives for this detail.
        assert_eq!(
            card["label"],
            format!("{name} stopped: the session was lost")
        );
        assert_eq!(
            card["label"].as_str().unwrap(),
            DirectOutcome::StoppedSessionLost.label_for_engine(engine, Some(detail(&card)))
        );
        let other = if name == "Cline" { "OpenCode" } else { "Cline" };
        assert!(!detail(&card).contains(other), "{}", detail(&card));
    }
}

#[tokio::test]
async fn b1035_the_delivery_event_stays_the_payload_of_the_contract() {
    let mem = started(Engine::CLINE, "cline", repo_target()).await;
    let p = lost_plan(&mem).await;
    finalize(&mem, &p, Some(three_files())).await;
    let ready = event(&mem, "delivery.ready");
    let members: Vec<&str> = ready
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(members, ["artifactId", "sha256", "sizeBytes"], "{ready}");
}

// ---- one file, none, no commit of the engine, a comparison that could not be made ------------------------------------------------------

#[tokio::test]
async fn b1035_one_file_none_and_a_run_without_a_commit_each_have_their_sentence() {
    for (engine, profile, name) in engines() {
        let cases = [
            (
                json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 1, "names": ["kata/rle.py"]}),
                format!(
                    "1 file of this copy differs from {name}'s last commit 979aa31: kata/rle.py {LIST}."
                ),
            ),
            (
                json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 0}),
                format!("This copy equals {name}'s last commit 979aa31."),
            ),
            (
                json!({"state": "done", "commit": LAST, "engineCommit": false, "count": 2,
                    "names": ["kata/primes.py", "kata/rle.py"]}),
                format!(
                    "{name} made no commit; 2 files of this copy differ from the commit the run started from, 979aa31: kata/primes.py, kata/rle.py {LIST}."
                ),
            ),
            (
                json!({"state": "done", "commit": LAST, "engineCommit": false, "count": 0}),
                format!(
                    "{name} made no commit, and this copy equals the commit the run started from, 979aa31."
                ),
            ),
            (
                json!({"state": "unknown"}),
                format!(
                    "Which files of this copy differ from {name}'s last commit could not be read."
                ),
            ),
        ];
        for (copy, sentence) in cases {
            let mem = started(engine, profile, repo_target()).await;
            let p = lost_plan(&mem).await;
            let card = finalize(&mem, &p, Some(copy.clone())).await;
            assert_eq!(
                detail(&card),
                format!("{LOST} {sentence}"),
                "{profile}: {copy}"
            );
        }
    }
}

// ---- the bound: the count is exact, the names take the room that is free ---------------------------------------------------------------

/// `n` names of 12 characters each, in path order.
fn many(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("gen/f{i:03}.txt")).collect()
}

#[tokio::test]
async fn b1035_more_names_than_the_detail_has_room_for_are_counted_and_the_rest_is_a_number() {
    // A zip run that holds a workflow file and used three sessions: two parts stand behind the sentence.
    let mem = started(
        Engine::CLINE,
        "cline",
        harness_protocol::target::RunTarget::S3Only,
    )
    .await;
    let mut p = lost_plan(&mem).await;
    p["sessions"] = json!(3);
    // The packager sends the names a detail could hold at the most (71 of these); 105 files differ.
    let copy = json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 105, "names": many(71)});
    let card = finalize_with(&mem, &p, workflow_finding(), packaged(Some(copy))).await;
    let d = detail(&card);
    assert!(
        d.chars().count() <= MAX_DIRECT_DETAIL_CHARS,
        "{} characters",
        d.chars().count()
    );
    let head = format!(
        "{LOST} 105 files of this copy differ from Cline's last commit 979aa31: gen/f000.txt, gen/f001.txt, "
    );
    assert!(d.starts_with(&head), "{d}");
    // Every other part stands whole behind the sentence: no name pushed one out or cut one.
    let behind = format!(" The run used 3 sessions. {WORKFLOW_NOTICE}");
    assert!(d.ends_with(&format!(" more {LIST}.{behind}")), "{d}");
    // The names are the first ones in order, and the number behind them is every file that is not named.
    let sentence = &d[LOST.len() + 1..d.len() - behind.len()];
    let (names, rest) = sentence
        .split_once(": ")
        .unwrap()
        .1
        .rsplit_once(" and ")
        .unwrap();
    let named: Vec<&str> = names.split(", ").collect();
    assert_eq!(named, many(named.len()));
    let more: usize = rest.split(' ').next().unwrap().parse().unwrap();
    assert_eq!(named.len() + more, 105, "{sentence}");
    // The room is used: one more name of 12 characters and its joiner would pass the limit (the notice's joiner is counted as two
    // characters and takes one here, so one character can stay free).
    assert!(
        d.chars().count() + 14 + 1 > MAX_DIRECT_DETAIL_CHARS,
        "{} characters, {} names",
        d.chars().count(),
        named.len()
    );
    assert!(
        named.len() < 71,
        "the other parts of the detail take room too"
    );
}

#[tokio::test]
async fn b1035_a_detail_with_no_room_keeps_every_other_part_and_leaves_the_sentence_out_whole() {
    // A session that left a summary with a long detail of its own and no final bundle: the plan's detail fills the limit.
    let mem = started(Engine::CLINE, "cline", repo_target()).await;
    mem.put_snapshot(COPY);
    let mut s = summary(DirectOutcome::StoppedTimeout, Some("m"), false);
    s.detail = Some("x".repeat(MAX_DIRECT_DETAIL_CHARS));
    mem.put_summary(&s);
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": {}, "failure": {}}}),
    )
    .await
    .unwrap();
    assert_eq!(p["headSource"], "snapshot");
    assert_eq!(
        p["detail"].as_str().unwrap().chars().count(),
        MAX_DIRECT_DETAIL_CHARS
    );
    let before = finalize(&mem, &p, None).await;
    let card = finalize(&mem, &p, Some(three_files())).await;
    assert_eq!(detail(&card), detail(&before));
    assert!(
        detail(&card)
            .ends_with("The work is the last saved snapshot, taken at 2026-10-13 18:50 UTC."),
        "{}",
        detail(&card)
    );
}

/// The plan of a run whose session left a summary with a detail of its own and no final bundle, made so long that the plan's detail
/// (the session's detail and the sentence about the copy) has `chars` characters.
async fn plan_with_a_detail_of(mem: &Mem, chars: usize) -> Value {
    const SNAPSHOT: &str = " The work is the last saved snapshot, taken at 2026-10-13 18:50 UTC.";
    mem.put_snapshot(COPY);
    let mut s = summary(DirectOutcome::StoppedTimeout, Some("m"), false);
    s.detail = Some("x".repeat(chars - 1 - SNAPSHOT.chars().count()));
    mem.put_summary(&s);
    let p = call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": {}, "failure": {}}}),
    )
    .await
    .unwrap();
    assert_eq!(p["detail"].as_str().unwrap().chars().count(), chars, "{p}");
    p
}

#[tokio::test]
async fn b1035_the_sentence_takes_exactly_the_room_that_is_free_and_is_never_cut() {
    let shortest = format!("3 files of this copy differ from Cline's last commit 979aa31 {LIST}.");
    let fits = shortest.chars().count();
    // Without a notice the sentence and its joiner are all that is added. With one, the notice stands last behind a joiner that is
    // counted as two characters.
    for (target, validated, behind) in [
        (repo_target(), json!({"pass": true}), 0),
        (
            harness_protocol::target::RunTarget::S3Only,
            workflow_finding(),
            WORKFLOW_NOTICE.chars().count() + 2,
        ),
    ] {
        // The plan's detail leaves room for the sentence in its shortest form and not for one character more: the count, no name.
        let mem = started(Engine::CLINE, "cline", target.clone()).await;
        let p = plan_with_a_detail_of(&mem, MAX_DIRECT_DETAIL_CHARS - behind - 1 - fits).await;
        let card = finalize_with(&mem, &p, validated.clone(), packaged(Some(three_files()))).await;
        let planned = p["detail"].as_str().unwrap();
        let notice = if behind == 0 {
            String::new()
        } else {
            format!(" {WORKFLOW_NOTICE}")
        };
        assert_eq!(
            detail(&card),
            format!("{planned} {shortest}{notice}"),
            "room for the sentence alone"
        );
        assert!(detail(&card).chars().count() <= MAX_DIRECT_DETAIL_CHARS);
        // One character less of room: the sentence is left out whole, and the detail is the one of an answer without the member.
        let mem = started(Engine::CLINE, "cline", target).await;
        let p = plan_with_a_detail_of(&mem, MAX_DIRECT_DETAIL_CHARS - behind - 1 - fits + 1).await;
        let before = finalize_with(&mem, &p, validated.clone(), packaged(None)).await;
        let card = finalize_with(&mem, &p, validated, packaged(Some(three_files()))).await;
        assert_eq!(detail(&card), detail(&before), "one character short");
        assert!(!detail(&card).contains("differ"), "{}", detail(&card));
    }
}

#[tokio::test]
async fn b1035_a_stop_by_the_harness_without_a_period_gets_one_before_the_sentence() {
    // A plan whose detail is one sentence of the harness with no period (a plan of an earlier form): the label's reason must still
    // end where that sentence ends when the sentence about the copy follows it.
    let mem = started(Engine::CLINE, "cline", repo_target()).await;
    let mut p = lost_plan(&mem).await;
    let stop = "The harness ended the run: 5 rounds in a row changed no file";
    p["outcome"] = json!("stopped_other");
    p["detail"] = json!(stop);
    p["label"] = json!(DirectOutcome::StoppedOther.label_for_engine(Engine::CLINE, Some(stop)));
    let card = finalize(&mem, &p, Some(three_files())).await;
    assert_eq!(
        detail(&card),
        format!(
            "{stop}. 3 files of this copy differ from Cline's last commit 979aa31: kata/dedupe.py, kata/digits.py, kata/rle.py {LIST}."
        )
    );
    assert_eq!(
        card["label"].as_str().unwrap(),
        DirectOutcome::StoppedOther.label_for_engine(Engine::CLINE, Some(detail(&card)))
    );
}

// ---- the parts around the sentence ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_the_sentence_stands_behind_the_copy_sentence_and_before_every_later_part() {
    // A zip run that holds a workflow file and used three sessions: the sentence about the copy, the sessions, then the notice last.
    let mem = started(
        Engine::OPENCODE,
        "opencode",
        harness_protocol::target::RunTarget::S3Only,
    )
    .await;
    let mut p = lost_plan(&mem).await;
    p["sessions"] = json!(3);
    let card = finalize_with(&mem, &p, workflow_finding(), packaged(Some(three_files()))).await;
    assert_eq!(
        detail(&card),
        format!(
            "{LOST} 3 files of this copy differ from OpenCode's last commit 979aa31: kata/dedupe.py, kata/digits.py, kata/rle.py {LIST}. The run used 3 sessions. {WORKFLOW_NOTICE}"
        )
    );
}

#[tokio::test]
async fn b1035_a_run_the_harness_ended_keeps_its_label_with_the_sentence_behind_its_detail() {
    // A cancel that no session answered: the detail begins with the harness's own stop, and its first sentence is the label's reason.
    let mem = started(Engine::CLINE, "cline", repo_target()).await;
    mem.put_snapshot(COPY);
    mem.0
        .runs
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .cancel_requested_at = Some("2026-10-13T18:55:00Z".into());
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": {}, "failure": {"Error": "States.Timeout"}}}),
    )
    .await
    .unwrap();
    let planned = p["detail"].as_str().unwrap().to_string();
    assert!(
        planned.starts_with("The harness ended the run: you stopped it")
            && planned
                .ends_with("The work is the last saved snapshot, taken at 2026-10-13 18:50 UTC."),
        "TRIGGER PRESENT: a stop by the harness that is delivered from a copy: {planned}"
    );
    let card = finalize(&mem, &p, Some(three_files())).await;
    assert_eq!(
        detail(&card),
        format!(
            "{planned} 3 files of this copy differ from Cline's last commit 979aa31: kata/dedupe.py, kata/digits.py, kata/rle.py {LIST}."
        )
    );
    assert_eq!(card["label"], p["label"]);
    assert_eq!(
        card["label"].as_str().unwrap(),
        DirectOutcome::StoppedOther.label_for_engine(Engine::CLINE, Some(detail(&card)))
    );
}

// ---- names are data --------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_a_name_is_shown_as_the_card_shows_a_path_elsewhere() {
    let mem = started(Engine::CLINE, "cline", repo_target()).await;
    let p = lost_plan(&mem).await;
    let long = format!("notes/{}.txt", "n".repeat(150));
    let copy = json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 4,
        "names": ["kata/caf\u{e9}.py", "notes/to do & done; v2.txt", "notes/two\nlines.txt", long]});
    let card = finalize(&mem, &p, Some(copy)).await;
    assert_eq!(
        detail(&card),
        format!(
            "{LOST} 4 files of this copy differ from Cline's last commit 979aa31: kata/caf\u{e9}.py, notes/to do & done; v2.txt, notes/two lines.txt, {}... {LIST}.",
            &long[..120]
        )
    );
}

// ---- nothing changes without the member, and for a run that was not lost ---------------------------------------------------------------

#[tokio::test]
async fn b1035_an_answer_without_the_member_gives_the_detail_of_before() {
    // The answer of an earlier packager, and one whose member is not what this reader knows.
    for copy in [
        None,
        Some(json!("three files")),
        Some(json!({"state": "later"})),
        Some(json!({"state": "done", "commit": "979aa31", "engineCommit": true, "count": 3})),
        Some(json!({"state": "done", "commit": LAST, "count": 3})),
        Some(json!({"state": "done", "commit": LAST, "engineCommit": true})),
        Some(
            json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 1, "names": ["a.py", "b.py"]}),
        ),
        Some(
            json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 2, "names": "a.py"}),
        ),
        Some(
            json!({"state": "done", "commit": LAST, "engineCommit": true, "count": 2, "names": ["a.py", 2]}),
        ),
    ] {
        let mem = started(Engine::CLINE, "cline", repo_target()).await;
        let mut p = lost_plan(&mem).await;
        p["sessions"] = json!(3);
        let card = finalize(&mem, &p, copy.clone()).await;
        assert_eq!(
            detail(&card),
            format!("{LOST} The run used 3 sessions."),
            "{copy:?}"
        );
    }
}

#[tokio::test]
async fn b1035_a_run_delivered_from_its_final_bundle_keeps_its_card_whatever_the_answer_holds() {
    for (engine, profile, _) in engines() {
        let mem = started(engine, profile, repo_target()).await;
        mem.put_bundle();
        let mut s = summary(
            DirectOutcome::ReportedDone,
            Some("Added the modules."),
            true,
        );
        s.engine.name = profile.into();
        s.label = DirectOutcome::ReportedDone.label_for_engine(engine, None);
        mem.put_summary(&s);
        let p = call(
            &mem,
            json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
                "session": {"turn": turn_output(true), "failure": {}}}),
        )
        .await
        .unwrap();
        assert_eq!(p["headSource"], "final", "{p}");
        let before = finalize(&mem, &p, None).await;
        let card = finalize(&mem, &p, Some(three_files())).await;
        assert_eq!(card, before, "{profile}");
        assert_eq!(card["label"], p["label"]);
        assert!(
            card.get("detail")
                .is_none_or(|d| !d.to_string().contains("copy")),
            "{card}"
        );
    }
}
