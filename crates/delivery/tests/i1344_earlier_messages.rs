//! Issue 1344: the engine's last message pointed back to "the finding table in my previous message", and EVIDENCE.md held no earlier
//! message. `plan-delivery` writes the engine's earlier messages into the plan's record (`earlierMessages` of `evidence/direct.json`), and
//! the packager quotes them under "## <engine>'s earlier messages", after the last message, oldest first, with one line when messages were
//! left out or the stored conversation could not be read whole. A record without the member gives the EVIDENCE.md of before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager, PlanFacts, render_evidence_for, top_dir};
use harness_protocol::common::Engine;
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource, banned_claim_word};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::io::{Cursor, Read};

const REPO: &str = "calc";
const LAST: &str = "Check 4: Done. See the finding table in my previous message.";
const PROMPT: &str = "Fix the findings of the review.";

fn evidence(engine: Option<Engine>) -> DirectEvidence {
    let outcome = DirectOutcome::ReportedDone;
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome,
        label: outcome.label().to_string(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some(LAST.into()),
        model_id: "us.anthropic.claude-opus-5-5".into(),
        engine_version: None,
        rules: vec![],
        usage: None,
        wall_s: Some(61),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: None,
        flow: None,
        engine,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

fn request(engine: Option<Engine>, base: &str, head: &str) -> PackageRequest {
    PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(base.into()),
        judged_base_sha: None,
        head_sha: head.into(),
        objective: PROMPT.into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: evidence(engine),
    }
}

/// The plan's record of this run with `earlier` as its member `earlierMessages` (left out when `None`).
fn record(earlier: Option<Value>) -> Vec<u8> {
    let mut r = json!({"schemaVersion": 1, "runId": RUN, "objective": PROMPT, "objectiveChars": PROMPT.len()});
    if let Some(e) = earlier {
        r["earlierMessages"] = e;
    }
    serde_json::to_vec_pretty(&r).unwrap()
}

fn md_of(engine: Option<Engine>, earlier: Value) -> String {
    render_evidence_for(
        &request(engine, &"2".repeat(40), &"1".repeat(40)),
        None,
        None,
        &PlanFacts::from_record(&record(Some(earlier)), RUN),
    )
}

/// The section of the earlier messages of `name`, up to the next heading.
fn section<'a>(md: &'a str, name: &str) -> &'a str {
    let heading = format!("## {name}'s earlier messages");
    let at = md
        .find(&heading)
        .unwrap_or_else(|| panic!("TRIGGER PRESENT: no section {heading}: {md}"));
    let rest = &md[at + heading.len()..];
    &md[at..at + heading.len() + rest.find("\n## ").unwrap_or(rest.len())]
}

fn table() -> String {
    let mut t = String::from("| Finding | Status |\n| --- | --- |\n");
    for i in 1..=47 {
        t.push_str(&format!("| F{i:02} | fixed |\n"));
    }
    t.trim_end().to_string()
}

#[tokio::test]
async fn i1344_the_earlier_messages_are_quoted_after_the_last_message_oldest_first() {
    let t = table();
    let md = md_of(
        None,
        json!({"messages": ["Starting with F01.", format!("The finding table:\n{t}")], "cut": 0, "read": "whole"}),
    );
    let s = section(&md, "Cline");
    let last = md.find("## Cline's last message").unwrap();
    assert!(
        last < md.find("## Cline's earlier messages").unwrap(),
        "{md}"
    );
    let first = s
        .find("> Starting with F01.")
        .unwrap_or_else(|| panic!("{s}"));
    let second = s
        .find("> The finding table:")
        .unwrap_or_else(|| panic!("{s}"));
    assert!(first < second, "oldest first: {s}");
    assert!(s.contains("> | F47 | fixed |"), "{s}");
    assert!(s.contains("stored conversation"), "{s}");
    assert!(s.contains("oldest first"), "{s}");
    assert!(
        !s.contains("could not be read") && !s.contains("older message"),
        "{s}"
    );
    assert!(banned_claim_word(s).is_none(), "{s}");
}

#[tokio::test]
async fn i1344_a_run_of_another_engine_gets_the_heading_with_its_own_name() {
    let md = md_of(
        Some(Engine::OPENCODE),
        json!({"messages": ["The table is below."], "cut": 0, "read": "whole"}),
    );
    let s = section(&md, "OpenCode");
    assert!(s.contains("> The table is below."), "{s}");
    assert!(!md.contains("Cline's earlier messages"), "{md}");
    assert!(!s.contains("Cline"), "{s}");
}

#[tokio::test]
async fn i1344_messages_left_out_and_a_partial_or_failed_read_are_said_in_one_line() {
    let cut = md_of(
        None,
        json!({"messages": ["c", "d"], "cut": 2, "read": "whole"}),
    );
    let s = section(&cut, "Cline");
    assert!(s.contains("2 older messages"), "{s}");
    assert!(s.contains(&format!("`ham watch {RUN}`")), "{s}");
    let one = md_of(None, json!({"messages": ["d"], "cut": 1, "read": "whole"}));
    assert!(section(&one, "Cline").contains("1 older message "), "{one}");
    let partial = md_of(
        None,
        json!({"messages": ["d"], "cut": 0, "read": "partial"}),
    );
    let s = section(&partial, "Cline");
    assert!(s.contains("could not be read"), "{s}");
    assert!(s.contains(&format!("`ham watch {RUN}`")), "{s}");
    let failed = md_of(None, json!({"messages": [], "cut": 0, "read": "failed"}));
    let s = section(&failed, "Cline");
    assert!(s.contains("could not be read"), "{s}");
    assert!(!s.contains("\n> "), "no quote: {s}");
    for md in [&cut, &partial, &failed] {
        assert!(banned_claim_word(section(md, "Cline")).is_none());
    }
}

#[tokio::test]
async fn i1344_a_member_of_the_wrong_shape_or_another_runs_record_adds_nothing() {
    let plain = render_evidence_for(
        &request(None, &"2".repeat(40), &"1".repeat(40)),
        None,
        None,
        &PlanFacts::from_record(&record(None), RUN),
    );
    for bad in [
        json!("a string"),
        json!({"messages": [1, 2], "cut": 0, "read": "whole"}),
        json!({"messages": "x", "cut": 0, "read": "whole"}),
    ] {
        assert_eq!(md_of(None, bad.clone()), plain, "{bad}");
    }
    let other = String::from_utf8(record(Some(
        json!({"messages": ["x"], "cut": 0, "read": "whole"}),
    )))
    .unwrap()
    .replace(RUN, "01K6A0000000000000000000S7");
    let md = render_evidence_for(
        &request(None, &"2".repeat(40), &"1".repeat(40)),
        None,
        None,
        &PlanFacts::from_record(other.as_bytes(), RUN),
    );
    assert!(!md.contains("earlier messages"), "{md}");
    // The trigger: a member of the right shape gets the section.
    section(
        &md_of(None, json!({"messages": ["x"], "cut": 0, "read": "whole"})),
        "Cline",
    );
}

/// The packager's EVIDENCE.md for `record` as the plan's record in the bucket; `<base>` and `<head>` stand for the commits of the world.
async fn packaged_md(record: Option<Vec<u8>>) -> String {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[("src/calc.py", "def add(a, b):\n    return a + b\n")]],
    );
    let head = commit(
        &work,
        &[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))],
        "swap",
    );
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    if let Some(r) = record {
        p.blobs
            .insert(&format!("runs/{RUN}/evidence/direct.json"), r);
    }
    let r = request(None, &shas[0], &head);
    p.package(&r).await.unwrap();
    let zip = p
        .blobs
        .get(&s3::deliverable_key(RUN, REPO, &head[..7]))
        .unwrap();
    let name = top_dir(REPO, RUN, &head) + "/EVIDENCE.md";
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut md = String::new();
    a.by_name(&name).unwrap().read_to_string(&mut md).unwrap();
    md
}

/// A record without the member gives EVIDENCE.md byte for byte as the base of issue 1344 wrote it: the golden file is the packager's output
/// at that base (`UPDATE_GOLDEN=1` rewrites it, which only a run at that base may do; the fixture's commits have fixed dates and names).
/// The last part holds the same world with the member, which gets the section.
#[tokio::test]
async fn i1344_a_record_without_the_member_gives_the_evidence_of_the_base() {
    let path = format!(
        "{}/tests/fixtures/i1344-evidence-without-earlier.txt",
        env!("CARGO_MANIFEST_DIR")
    );
    let md = packaged_md(Some(record(None))).await;
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &md).unwrap();
    }
    assert_eq!(
        md,
        std::fs::read_to_string(&path).unwrap(),
        "EVIDENCE.md changed (UPDATE_GOLDEN=1 rewrites the file, which is the text of the base of issue 1344)"
    );
    let with = packaged_md(Some(record(Some(
        json!({"messages": ["The table."], "cut": 0, "read": "whole"}),
    ))))
    .await;
    let s = section(&with, "Cline");
    assert!(s.contains("> The table."), "{with}");
    // The section is the one difference: without it the file is the base's, byte for byte.
    assert_eq!(with.replacen(&format!("{s}\n"), "", 1), md);
}
