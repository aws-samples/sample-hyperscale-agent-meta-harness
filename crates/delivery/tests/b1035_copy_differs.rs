//! A run that ends as lost delivers the last copy the worker saved of the work tree, and that copy can come from the middle of
//! the engine's edit. The zip of such a run says which files of the delivered copy differ from the engine's last commit.
//!
//! Found by a non-author's reading of a lost OpenCode run on release 5.42: the delivered zip held one module in the middle of a try
//! beside two repairs that were finished and not committed, and neither the run card nor EVIDENCE.md named a file.
//!
//! * A copy is one commit on top of the engine's `HEAD` with the subject `harness: snapshot <n>`. The packager reads the first parents
//!   from the delivered head down to the first commit that is no copy and names the files that differ from it: changed, added and
//!   removed, a rename as one removed and one added. The count is exact; EVIDENCE.md names at most as many files as its Rules row can
//!   (`MAX_RULE_FILES`) and says how many more there are.
//! * The packager's answer carries the same facts in the member `copyDiffers`, beside the members of the `delivery.ready` payload, for
//!   the sentence of the run card.
//! * A copy holds no file the repository ignores (the worker stages a copy with the repository's own rules), so none is named.
//! * When the engine made no commit the text says so and compares with the commit the run started from.
//! * A comparison that cannot be made is one sentence, followed by the paragraph of issue 1345 on what a copy leaves out. The package is made all the same, with the same entries but for those words.
//! * A run that is delivered from its final bundle gets no such section and no such member.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::copy_differs::START_SUBJECTS;
use delivery::git::Git;
use delivery::lambda::packager_event;
use delivery::packager::{PackageRequest, Packager, render_evidence};
use delivery::validator::DeliveryTarget;
use harness_protocol::common::Engine;
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, HeadSource, MAX_DIRECT_DETAIL_CHARS, MAX_RULE_FILES,
    banned_claim_word,
};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;

const REPO: &str = "kata";
const DETAIL: &str =
    "no heartbeat for 600 s. The work is the last saved snapshot, taken at 2026-12-01 10:19 UTC.";
const HEADING: &str = "## The delivered copy";
const SAVED: &str = "The delivered work is a copy of the work tree that the harness saved.";
/// Issue 1345: the paragraph that ends the section in every state, when no file that differs lies in a folder the worker leaves out.
const LEFT_OUT: &str = "Like the end commit, the copy leaves out untracked files that an ignore rule matches: the harness lists `node_modules/` in any folder, `build/` at the top of the repository when the commit the session started on had no file there, and `target/` unless `run.exclude_target_dir` is `false`, in the repository's local exclude list. A file a commit tracks stays in the copy, and a `.gitignore` line `!node_modules/` or `!/build/` keeps such a folder. So a copy, the one that `ham pull <runId> --snapshot` downloads included, lacks the installed packages that these rules leave out: install them again.";

const RLE: &str = "def encode(text):\n    out = []\n    i = 0\n    while i < len(text):\n        j = i\n        while j < len(text) and text[j] == text[i]:\n            j += 1\n        out.append(f\"{text[i]}{j - i}\")\n        i = j\n    return \"\".join(out)\n";
/// The module in the middle of a try: one sign of line 6 turned, as the copy of the lost run held it.
const RLE_MID_EDIT: &str = "def encode(text):\n    out = []\n    i = 0\n    while i < len(text):\n        j = i\n        while j < len(text) and text[j] != text[i]:\n            j += 1\n        out.append(f\"{text[i]}{j - i}\")\n        i = j\n    return \"\".join(out)\n";
const DIGITS: &str = "def digits(n):\n    return [int(c) for c in str(n)]\n";
const DIGITS_REPAIRED: &str = "def digits(n):\n    return [int(c) for c in str(abs(n))]\n";
const DEDUPE: &str = "def dedupe(items):\n    return list(dict.fromkeys(items))\n";
const DEDUPE_REPAIRED: &str = "def dedupe(items):\n    seen = []\n    for item in items:\n        if item not in seen:\n            seen.append(item)\n    return seen\n";

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    /// The commit the run started from: the person's own.
    base: String,
    p: Packager<MemBlobs, FakeArtifacts>,
}

fn packager(root: &std::path::Path, git: Git) -> Packager<MemBlobs, FakeArtifacts> {
    Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git,
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        gitleaks_bin: common_gitleaks_bin(),
    }
}

/// A repository as a run finds it: three modules of a kata and an ignore rule, in one commit of the person's own.
fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[
            ("kata/rle.py", RLE),
            ("kata/digits.py", DIGITS),
            ("kata/dedupe.py", DEDUPE),
            (".gitignore", "*.log\nbuild/\n"),
        ]],
    );
    let p = packager(&root, Git::new("git", &home));
    World {
        _tmp: tmp,
        root,
        work,
        base: shas[0].clone(),
        p,
    }
}

/// A commit of the engine: its own subject.
fn engine_commit(w: &World, files: &[(&str, Option<&str>)], subject: &str) -> String {
    commit(&w.work, files, subject)
}

/// Copy `n` of the work tree as the worker saves it: every file that the repository's rules do not ignore, in one commit on the
/// current head with the worker's subject.
fn copy(w: &World, files: &[(&str, Option<&str>)], n: u32) -> String {
    commit(&w.work, files, &format!("harness: snapshot {n}"))
}

/// Stores the work repository's head as the run's verified bundle, as the bundle validator leaves it; returns the head.
fn staged(w: &World) -> String {
    let f = w.root.join("verified.bundle");
    let head = verified_bundle(&w.work, RUN, &f);
    w.p.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    head
}

/// What the plan hands the packager for a run that ended as lost and is delivered from `source`.
fn lost(source: HeadSource, engine: Option<Engine>) -> DirectEvidence {
    let name = Engine::or_default(engine).display_name().to_string();
    DirectEvidence {
        refused_storage_writes: 0,
        outcome: DirectOutcome::StoppedSessionLost,
        label: format!("{name} stopped: the session was lost"),
        detail: Some(DETAIL.into()),
        stop_reason: None,
        cline_message: None,
        message_before_review: None,
        copies: None,
        backend_version: None,
        model_id: "us.anthropic.claude-sonnet-5-5".into(),
        engine_version: None,
        rules: vec![],
        usage: None,
        wall_s: None,
        head_source: source,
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

fn req(w: &World, head: &str, d: DirectEvidence) -> PackageRequest {
    PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(w.base.clone()),
        judged_base_sha: None,
        head_sha: head.into(),
        objective: "Write the kata's modules with their tests".into(),
        target: DeliveryTarget::PullRequest,
        workflow_files: false,
        pr_url: None,
        direct: d,
    }
}

/// The packager's answer as its Lambda gives it, and the entries of the zip it stored: the path under the top folder and the bytes.
async fn packaged(
    p: &Packager<MemBlobs, FakeArtifacts>,
    r: &PackageRequest,
) -> (Value, BTreeMap<String, Vec<u8>>) {
    let answer = packager_event(p, serde_json::to_value(r).unwrap())
        .await
        .expect("the package is made");
    let key = s3::deliverable_key(RUN, REPO, &r.head_sha[..7]);
    let zip = p.blobs.get(&key).expect("the zip is stored");
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut entries = BTreeMap::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let rel = name
            .split_once('/')
            .map_or(name.clone(), |(_, rest)| rest.to_string());
        let mut body = Vec::new();
        f.read_to_end(&mut body).unwrap();
        entries.insert(rel, body);
    }
    (answer, entries)
}

fn evidence_md(entries: &BTreeMap<String, Vec<u8>>) -> String {
    String::from_utf8(entries["EVIDENCE.md"].clone()).unwrap()
}

/// The section on the delivered copy: its lines from below the heading to the next heading, without the empty lines around them.
fn section(md: &str) -> Vec<String> {
    let mut lines: Vec<String> = md
        .lines()
        .skip_while(|l| *l != HEADING)
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .map(str::to_string)
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    lines
}

/// The subject of the commit the work repository stands on.
fn subject(w: &World) -> String {
    git(&w.work, &["log", "-1", "--format=%s"])
}

// ---- the lost run of the finding: one module in the middle of a try beside two finished repairs ----------------------------------------

#[tokio::test]
async fn b1035_a_copy_from_the_middle_of_an_edit_names_the_files_that_differ_from_the_engines_last_commit()
 {
    let w = world();
    let last = engine_commit(
        &w,
        &[(
            "tests/test_rle.py",
            Some(
                "from kata.rle import encode\n\ndef test_encode():\n    assert encode(\"aaabcc\") == \"a3b1c2\"\n",
            ),
        )],
        "Add the test of the run-length module",
    );
    // Copy 14: the review's two repairs, finished and not committed, and one line of the third module in the middle of a try.
    let head = copy(
        &w,
        &[
            ("kata/rle.py", Some(RLE_MID_EDIT)),
            ("kata/digits.py", Some(DIGITS_REPAIRED)),
            ("kata/dedupe.py", Some(DEDUPE_REPAIRED)),
        ],
        14,
    );
    println!(
        "B1035 TRIGGER PRESENT: the delivered head is a copy on the engine's last commit: {}",
        subject(&w) == "harness: snapshot 14" && git(&w.work, &["rev-parse", "HEAD^"]) == last
    );
    assert_eq!(subject(&w), "harness: snapshot 14");
    staged(&w);
    let r = req(
        &w,
        &head,
        lost(HeadSource::Snapshot, Some(Engine::OPENCODE)),
    );
    let (answer, entries) = packaged(&w.p, &r).await;
    let md = evidence_md(&entries);
    assert_eq!(
        section(&md),
        vec![
            format!(
                "{SAVED} 3 files of it differ from OpenCode's last commit `{}`. OpenCode had not committed them when the copy was saved, so one of them may be half done:",
                &last[..7]
            ),
            String::new(),
            "- kata/dedupe.py (changed)".to_string(),
            "- kata/digits.py (changed)".to_string(),
            "- kata/rle.py (changed)".to_string(),
            String::new(),
            LEFT_OUT.to_string(),
        ],
        "{md}"
    );
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": last, "engineCommit": true, "count": 3,
            "names": ["kata/dedupe.py", "kata/digits.py", "kata/rle.py"]}),
        "{answer}"
    );
    // The section stands with what the harness says of the delivery: behind the engine's message, before what the harness did.
    let at = |needle: &str| {
        md.find(needle)
            .unwrap_or_else(|| panic!("{needle} in {md}"))
    };
    assert!(
        at("## OpenCode's last message") < at(HEADING)
            && at(HEADING) < at("## What the harness did"),
        "{md}"
    );
    assert_eq!(banned_claim_word(&md), None, "{md}");
    // The copy is delivered as it was saved: the zip holds the module as the copy held it.
    assert_eq!(entries["src/kata/rle.py"], RLE_MID_EDIT.as_bytes());
    assert_eq!(entries["src/kata/digits.py"], DIGITS_REPAIRED.as_bytes());
}

#[tokio::test]
async fn b1035_a_copy_that_equals_the_engines_last_commit_says_so() {
    let w = world();
    let last = engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    let head = copy(&w, &[], 3);
    assert_ne!(head, last, "the copy is a commit of its own");
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    let md = evidence_md(&entries);
    assert_eq!(
        section(&md),
        vec![
            format!(
                "{SAVED} It equals Cline's last commit `{}`: no file differs.",
                &last[..7]
            ),
            String::new(),
            LEFT_OUT.to_string(),
        ],
        "{md}"
    );
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": last, "engineCommit": true, "count": 0}),
        "{answer}"
    );
}

// ---- added, ignored, removed and renamed files ---------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_an_added_file_is_named_and_a_file_the_repository_ignores_is_not() {
    let w = world();
    let last = engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    // What the work tree held when the copy was made: a new module, a log and a build folder. The repository's rules ignore the last two.
    write_files(
        &w.work,
        &[
            ("debug.log", "run 1\n"),
            ("build/out.bin", "0101\n"),
            ("kata/primes.py", "def primes(n):\n    return []\n"),
        ],
    );
    let head = copy(&w, &[], 5);
    assert!(
        w.work.join("debug.log").exists() && w.work.join("build/out.bin").exists(),
        "the ignored files are in the work tree"
    );
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    let md = evidence_md(&entries);
    assert_eq!(
        section(&md),
        vec![
            format!(
                "{SAVED} 1 file of it differs from Cline's last commit `{}`. Cline had not committed it when the copy was saved, so it may be half done:",
                &last[..7]
            ),
            String::new(),
            "- kata/primes.py (added)".to_string(),
            String::new(),
            LEFT_OUT.to_string(),
        ],
        "{md}"
    );
    assert_eq!(answer["copyDiffers"]["count"], 1);
    assert_eq!(answer["copyDiffers"]["names"], json!(["kata/primes.py"]));
    assert!(!md.contains("debug.log") && !md.contains("out.bin"), "{md}");
    assert!(
        !entries.contains_key("src/debug.log"),
        "the copy holds no ignored file"
    );
}

#[tokio::test]
async fn b1035_a_removed_file_is_named_and_a_rename_is_one_removed_and_one_added() {
    let w = world();
    let last = engine_commit(
        &w,
        &[(
            "kata/vowels.py",
            Some("def count_vowels(text):\n    return 0\n"),
        )],
        "Add the vowel counter",
    );
    std::fs::rename(w.work.join("kata/dedupe.py"), w.work.join("kata/unique.py")).unwrap();
    let head = copy(&w, &[("kata/digits.py", None)], 7);
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    let md = evidence_md(&entries);
    assert_eq!(
        section(&md)[2..],
        [
            "- kata/dedupe.py (removed)".to_string(),
            "- kata/digits.py (removed)".to_string(),
            "- kata/unique.py (added)".to_string(),
            String::new(),
            LEFT_OUT.to_string(),
        ],
        "{md}"
    );
    assert!(
        section(&md)[0].contains(&format!(
            "3 files of it differ from Cline's last commit `{}`",
            &last[..7]
        )),
        "{md}"
    );
    assert_eq!(answer["copyDiffers"]["count"], 3);
    assert!(
        !entries.contains_key("src/kata/digits.py"),
        "the copy holds no removed file"
    );
}

// ---- the bound ------------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_more_files_than_evidence_names_are_counted_exactly_and_the_rest_is_a_number() {
    let w = world();
    let last = engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    let more = 5;
    let all = MAX_RULE_FILES + more;
    let names: Vec<String> = (0..all).map(|i| format!("gen/f{i:03}.txt")).collect();
    let files: Vec<(&str, Option<&str>)> =
        names.iter().map(|n| (n.as_str(), Some("x\n"))).collect();
    let head = copy(&w, &files, 9);
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    let md = evidence_md(&entries);
    let mut lines = section(&md);
    // Issue 1345: the section ends with an empty line and the paragraph on what the copy leaves out; the lines above are as before.
    assert_eq!(
        lines.split_off(lines.len() - 2),
        vec![String::new(), LEFT_OUT.to_string()],
        "{md}"
    );
    assert!(
        lines[0].contains(&format!(
            "{all} files of it differ from Cline's last commit `{}`",
            &last[..7]
        )),
        "the count is every file: {}",
        lines[0]
    );
    // The paragraph, an empty line, as many names as the Rules row of this file can hold, and one line for the rest.
    assert_eq!(lines.len(), 2 + MAX_RULE_FILES + 1, "{md}");
    let listed: Vec<String> = names
        .iter()
        .take(MAX_RULE_FILES)
        .map(|n| format!("- {n} (added)"))
        .collect();
    assert_eq!(
        lines[2..2 + MAX_RULE_FILES],
        listed[..],
        "the first names in path order"
    );
    assert_eq!(lines[2 + MAX_RULE_FILES], format!("- and {more} more"));
    // The answer: the exact count, and the first names as far as a card's detail could hold them (12 characters and 2 for the joiner
    // each: 71 names are 994 characters, 72 would be 1,008).
    let copy = &answer["copyDiffers"];
    assert_eq!(copy["count"], json!(all));
    let sent: Vec<&str> = copy["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    assert_eq!(sent.len(), 71, "{copy}");
    assert_eq!(
        sent[..],
        names.iter().map(String::as_str).collect::<Vec<_>>()[..71]
    );
    let used: usize = sent.iter().map(|n| n.chars().count() + 2).sum();
    assert!(
        used <= MAX_DIRECT_DETAIL_CHARS && used + 14 > MAX_DIRECT_DETAIL_CHARS,
        "the names fill what a detail holds and no more: {used}"
    );
}

// ---- names are data -------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_a_name_is_shown_as_the_file_shows_a_path_elsewhere() {
    let w = world();
    engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    let long = format!("notes/{}.txt", "n".repeat(150));
    let head = copy(
        &w,
        &[
            ("notes/to do & done; v2.txt", Some("a\n")),
            ("kata/caf\u{e9}.py", Some("b\n")),
            ("notes/two\nlines.txt", Some("c\n")),
            ("notes/it's \"quoted\".txt", Some("d\n")),
            ("notes/tab\there.txt", Some("e\n")),
            (long.as_str(), Some("f\n")),
        ],
        11,
    );
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    let md = evidence_md(&entries);
    let lines = section(&md);
    // A line break and a tab in a name are a space each, so a name stays on its own line; a long path is cut and ends with three dots.
    let cut = format!("- {}... (added)", &long[..120]);
    assert_eq!(
        lines[2..],
        [
            "- kata/caf\u{e9}.py (added)".to_string(),
            "- notes/it's \"quoted\".txt (added)".to_string(),
            cut,
            "- notes/tab here.txt (added)".to_string(),
            "- notes/to do & done; v2.txt (added)".to_string(),
            "- notes/two lines.txt (added)".to_string(),
            String::new(),
            LEFT_OUT.to_string(),
        ],
        "{md}"
    );
    assert_eq!(answer["copyDiffers"]["count"], 6);
    assert_eq!(
        answer["copyDiffers"]["names"][5], "notes/two lines.txt",
        "{answer}"
    );
    // The zip itself holds each file under its own name.
    assert!(
        entries.contains_key("src/notes/two\nlines.txt"),
        "{:?}",
        entries.keys()
    );
}

// ---- the engine made no commit ---------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_a_run_whose_engine_made_no_commit_says_so_and_compares_with_the_commit_the_run_started_from()
 {
    // The harness's own commit at the start of the run stands on the person's commit; the engine has written files and committed none.
    let w = world();
    let starter = commit(
        &w.work,
        &[("AGENTS.md", Some("# DOX\n"))],
        "harness: DOX starter",
    );
    let head = copy(
        &w,
        &[
            ("kata/rle.py", Some(RLE_MID_EDIT)),
            ("kata/primes.py", Some("def primes(n):\n    return []\n")),
        ],
        2,
    );
    staged(&w);
    let (answer, entries) = packaged(
        &w.p,
        &req(
            &w,
            &head,
            lost(HeadSource::Snapshot, Some(Engine::OPENCODE)),
        ),
    )
    .await;
    let md = evidence_md(&entries);
    assert_eq!(
        section(&md),
        vec![
            format!(
                "{SAVED} OpenCode made no commit in this run. 2 files of the copy differ from the commit the run started from, `{}`, so one of them may be half done:",
                &starter[..7]
            ),
            String::new(),
            "- kata/primes.py (added)".to_string(),
            "- kata/rle.py (changed)".to_string(),
            String::new(),
            LEFT_OUT.to_string(),
        ],
        "the harness's own file of the start is not named: {md}"
    );
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": starter, "engineCommit": false, "count": 2,
            "names": ["kata/primes.py", "kata/rle.py"]}),
        "{answer}"
    );
}

#[tokio::test]
async fn b1035_a_copy_on_the_staged_base_compares_with_that_base() {
    let w = world();
    let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 1);
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": w.base, "engineCommit": false, "count": 1, "names": ["kata/rle.py"]}),
        "{answer}"
    );
    assert!(
        section(&evidence_md(&entries))[0].starts_with(&format!(
            "{SAVED} Cline made no commit in this run. 1 file of the copy differs from the commit the run started from, `{}`, so it may be half done:",
            &w.base[..7]
        )),
        "{}",
        evidence_md(&entries)
    );
    // A copy with nothing in it on that base: the other sentence of a run without a commit.
    let w = world();
    let head = copy(&w, &[], 1);
    staged(&w);
    let (_, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    assert_eq!(
        section(&evidence_md(&entries)),
        vec![
            format!(
                "{SAVED} Cline made no commit in this run, and the copy equals the commit the run started from, `{}`: no file differs.",
                &w.base[..7]
            ),
            String::new(),
            LEFT_OUT.to_string(),
        ]
    );
}

#[tokio::test]
async fn b1035_a_follow_up_that_started_from_a_delivered_copy_compares_with_that_copy() {
    // The run this one continues was delivered from a copy, so the staged base is a copy's commit. It is where this run started.
    let w = world();
    engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    let earlier = copy(&w, &[("kata/dedupe.py", Some(DEDUPE_REPAIRED))], 4);
    let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 1);
    staged(&w);
    let mut r = req(&w, &head, lost(HeadSource::Snapshot, None));
    r.base_sha = Some(earlier.clone());
    let (answer, _) = packaged(&w.p, &r).await;
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": earlier, "engineCommit": false, "count": 1, "names": ["kata/rle.py"]}),
        "{answer}"
    );
}

#[tokio::test]
async fn b1035_a_copy_on_a_commit_below_the_staged_base_is_compared_with_nothing() {
    // The engine moved its HEAD back below the commit the run started from, and the copy was saved there. The commit below the copy is
    // the person's own and older than the run: it is neither the engine's last commit nor where the run started.
    let w = world();
    let older = w.base.clone();
    let staged_base = engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "The second commit of the repository's owner",
    );
    git(&w.work, &["reset", "-q", "--hard", &older]);
    let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 1);
    assert_eq!(git(&w.work, &["rev-parse", "HEAD^"]), older);
    staged(&w);
    let mut r = req(&w, &head, lost(HeadSource::Snapshot, None));
    r.base_sha = Some(staged_base);
    let (answer, entries) = packaged(&w.p, &r).await;
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "unknown"}),
        "{answer}"
    );
    assert_eq!(
        section(&evidence_md(&entries)),
        vec![
            format!(
                "{SAVED} Which of its files differ from Cline's last commit could not be read."
            ),
            String::new(),
            LEFT_OUT.to_string(),
        ]
    );
    assert_eq!(
        entries["src/kata/rle.py"],
        RLE_MID_EDIT.as_bytes(),
        "the copy is delivered"
    );
}

// ---- which commit is the engine's last ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_the_engines_last_commit_is_found_below_every_copy_of_the_work_tree() {
    // A later session restored copy 14 and worked on top of it, and what an earlier session left was committed by the harness: the
    // head lies three copies above the engine's last commit.
    let w = world();
    let last = engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    commit(
        &w.work,
        &[("kata/dedupe.py", Some(DEDUPE_REPAIRED))],
        "harness: turn 1",
    );
    copy(
        &w,
        &[("kata/primes.py", Some("def primes(n):\n    return []\n"))],
        14,
    );
    let head = commit(
        &w.work,
        &[("kata/rle.py", Some(RLE_MID_EDIT))],
        "harness: read back 2",
    );
    staged(&w);
    let (answer, _) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": last, "engineCommit": true, "count": 3,
            "names": ["kata/dedupe.py", "kata/primes.py", "kata/rle.py"]}),
        "every file the engine did not commit: {answer}"
    );
}

#[tokio::test]
async fn b1035_a_commit_of_the_engine_above_a_restored_copy_is_its_last_commit() {
    let w = world();
    engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    copy(&w, &[("kata/dedupe.py", Some(DEDUPE_REPAIRED))], 14);
    // The engine's commit in the next session. Its message quotes a copy's subject in its body, and it is the engine's all the same:
    // only the subject of a commit says what it is.
    let last = engine_commit(
        &w,
        &[("kata/primes.py", Some("def primes(n):\n    return []\n"))],
        "Add primes\n\nharness: snapshot 14",
    );
    let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 15);
    staged(&w);
    let (answer, _) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": last, "engineCommit": true, "count": 1, "names": ["kata/rle.py"]}),
        "{answer}"
    );
}

#[tokio::test]
async fn b1035_a_long_subject_that_begins_like_a_copys_is_no_copy() {
    // The read of a subject is cut at the length of the longest copy's subject. A longer one never reads as a copy's.
    let w = world();
    let last = engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number and say in a long subject why that was needed at all",
    );
    let odd = engine_commit(
        &w,
        &[("kata/primes.py", Some("def primes(n):\n    return []\n"))],
        "harness: read back 4294967295 and more words behind the number",
    );
    let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 3);
    staged(&w);
    let (answer, _) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    assert_eq!(answer["copyDiffers"]["commit"], json!(odd), "{answer}");
    assert_ne!(answer["copyDiffers"]["commit"], json!(last));
    assert_eq!(answer["copyDiffers"]["count"], 1);
    assert_eq!(
        answer["copyDiffers"]["engineCommit"],
        json!(true),
        "{answer}"
    );
}

#[tokio::test]
async fn b1035_an_engine_commit_whose_subject_begins_with_the_word_harness_is_the_engines() {
    // A part of the person's project can be called harness. The run's start is told by the worker's own whole subjects, so the
    // engine's commit of that part is the engine's.
    let w = world();
    let last = engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "harness: add a retry to the test runner",
    );
    let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 3);
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "done", "commit": last, "engineCommit": true, "count": 1, "names": ["kata/rle.py"]}),
        "{answer}"
    );
    let md = evidence_md(&entries);
    assert!(!md.contains("made no commit in this run"), "{md}");
}

#[tokio::test]
async fn b1035_each_subject_the_worker_gives_the_runs_start_is_no_commit_of_the_engine() {
    // The worker's commits at the start of a run, each as git cuts it for the read: the engine made no commit, and the copy is
    // compared with that commit.
    for subject in START_SUBJECTS {
        let w = world();
        let start = commit(&w.work, &[("AGENTS.md", Some("# DOX\n"))], subject);
        let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 2);
        staged(&w);
        let (answer, _) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
        assert_eq!(
            answer["copyDiffers"]["commit"],
            json!(start),
            "{subject}: {answer}"
        );
        assert_eq!(
            answer["copyDiffers"]["engineCommit"],
            json!(false),
            "{subject}: {answer}"
        );
    }
}

// ---- a comparison that cannot be made never fails the delivery -------------------------------------------------------------------------

/// A git that cannot do what its arguments name with `word`: it says so and ends as git ends on a fault. Everything else is git.
fn git_that_cannot(root: &std::path::Path, word: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join(format!("git-without{word}"));
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n  case \"$a\" in\n    {word}) echo \"fatal: this git cannot read that\" >&2; exit 128 ;;\n  esac\ndone\nexec git \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// Issue 761: `md` with the two `## Contents` lines of the risk report before the manifest line, as the packager writes them when the zip
/// holds the report; nothing else of the file changes.
fn with_risk_lines(md: &str) -> String {
    let manifest = "- `MANIFEST.sha256`: ";
    md.replace(
        manifest,
        &format!(
            "- `RISK.md`: the advisory risk report of this change: the eight dimensions and the hard stops, by the policy of the base commit\n\
             - `evidence/risk.json`: the same report as data, with the signals behind each floor\n{manifest}"
        ),
    )
}

const NOT_READ: &str = "Which of its files differ from Cline's last commit could not be read.";

#[tokio::test]
async fn b1035_a_chain_or_a_tree_that_cannot_be_read_is_one_sentence_and_the_zip_is_the_same_but_for_the_words()
 {
    let w = world();
    engine_commit(
        &w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 6);
    staged(&w);
    let r = req(&w, &head, lost(HeadSource::Snapshot, None));
    let (good_answer, good) = packaged(&w.p, &r).await;
    assert_eq!(good_answer["copyDiffers"]["state"], "done", "{good_answer}");
    // What the packager wrote for this request before it compared anything: the file without the section.
    // Issue 761: and the two lines of the risk report under `## Contents`.
    let before = with_risk_lines(&render_evidence(&r));
    assert!(!before.contains(HEADING));

    for word in ["--first-parent", "diff-tree"] {
        let home = w.root.join("home");
        let p = packager(
            &w.root.join(format!("other{word}")),
            Git::new(git_that_cannot(&w.root, word), &home),
        );
        p.blobs.insert(
            &verified_bundle_key(RUN),
            w.p.blobs.get(&verified_bundle_key(RUN)).unwrap(),
        );
        let (answer, entries) = packaged(&p, &r).await;
        assert_eq!(
            answer["copyDiffers"],
            json!({"state": "unknown"}),
            "{word}: {answer}"
        );
        let md = evidence_md(&entries);
        assert_eq!(
            section(&md),
            vec![
                format!("{SAVED} {NOT_READ}"),
                String::new(),
                LEFT_OUT.to_string(),
            ],
            "{word}: {md}"
        );
        // But for the section, EVIDENCE.md is the file as it was written before.
        let without = md.replace(
            &format!("{HEADING}\n\n{SAVED} {NOT_READ}\n\n{LEFT_OUT}\n\n"),
            "",
        );
        assert_eq!(without, before, "{word}");
        // Every other entry of the zip is the one the plain git gives: the code, the bundle and the evidence.
        let names = |e: &BTreeMap<String, Vec<u8>>| e.keys().cloned().collect::<Vec<_>>();
        assert_eq!(names(&entries), names(&good), "{word}");
        for (name, body) in &entries {
            if name != "EVIDENCE.md" && name != "MANIFEST.sha256" {
                assert_eq!(body, &good[name], "{word}: {name}");
            }
        }
        assert!(entries.contains_key("repo.bundle") && entries.contains_key("src/kata/rle.py"));
        for member in ["artifactId", "sha256", "sizeBytes"] {
            assert!(answer.get(member).is_some(), "{word}: {answer}");
        }
    }
}

#[tokio::test]
async fn b1035_a_copy_without_a_commit_below_it_is_the_same_sentence() {
    // The engine removed its repository, so the worker stored the whole tree as a commit with no parent.
    let w = world();
    let tree = git(&w.work, &["write-tree"]);
    let head = git(
        &w.work,
        &["commit-tree", &tree, "-m", "harness: snapshot 2"],
    );
    git(&w.work, &["update-ref", "refs/heads/main", &head]);
    assert_eq!(git(&w.work, &["rev-list", "--count", "HEAD"]), "1");
    staged(&w);
    let (answer, entries) = packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, None))).await;
    assert_eq!(
        answer["copyDiffers"],
        json!({"state": "unknown"}),
        "{answer}"
    );
    assert_eq!(
        section(&evidence_md(&entries)),
        vec![
            format!("{SAVED} {NOT_READ}"),
            String::new(),
            LEFT_OUT.to_string(),
        ]
    );
    assert_eq!(
        entries["src/kata/rle.py"],
        RLE.as_bytes(),
        "the copy is delivered"
    );
}

// ---- a run that did not end as lost: nothing changes ----------------------------------------------------------------------------------

/// A run that ended in order on the same history: the harness committed what the engine left, and the final bundle is delivered.
fn final_run(w: &World) -> (String, PackageRequest) {
    engine_commit(
        w,
        &[("kata/digits.py", Some(DIGITS_REPAIRED))],
        "Repair digits for a negative number",
    );
    let head = commit(
        &w.work,
        &[("kata/rle.py", Some(RLE_MID_EDIT))],
        "harness: turn 1",
    );
    staged(w);
    let mut d = lost(HeadSource::Final, None);
    d.outcome = DirectOutcome::ReportedDone;
    d.label = "Cline reported done".into();
    d.detail = None;
    d.stop_reason = Some("end_turn".into());
    d.cline_message = Some("Repaired digits and started on the run-length module.".into());
    d.wall_s = Some(190);
    (head.clone(), req(w, &head, d))
}

#[tokio::test]
async fn b1035_a_run_delivered_from_its_final_bundle_gets_no_section_and_no_member() {
    let w = world();
    let (_, r) = final_run(&w);
    let (answer, entries) = packaged(&w.p, &r).await;
    let md = evidence_md(&entries);
    assert!(!md.contains(HEADING) && !md.contains("differ"), "{md}");
    // Issue 761: and the two lines of the risk report under `## Contents`.
    assert_eq!(
        md,
        with_risk_lines(&render_evidence(&r)),
        "the file is the request's alone, with the two lines of the risk report"
    );
    let members: Vec<&str> = answer
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(members, ["artifactId", "sha256", "sizeBytes"], "{answer}");
}

#[tokio::test]
async fn b1035_the_evidence_file_of_a_run_that_was_not_lost_is_the_file_of_the_release_before_byte_for_byte()
 {
    // The golden file is EVIDENCE.md as release 5.44 wrote it for this request: it was written by the packager of that release, before
    // the change (the fixture's commits have fixed dates and names, so its commit ids are the same on every machine).
    // Issue 1112: the sentence on the end commit follows the zip's copy of the plan's record, which plan-delivery writes before the
    // packager runs; this run's record says the end of the session made the commit `harness: turn 1`.
    let w = world();
    let (_, r) = final_run(&w);
    w.p.blobs.insert(
        &format!("runs/{RUN}/evidence/direct.json"),
        br#"{"summary": {"git": {"committedByHarness": true}}}"#.to_vec(),
    );
    let (_, entries) = packaged(&w.p, &r).await;
    let md = evidence_md(&entries);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/evidence-final-run-before-b1035.txt"
    );
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(path, &md).unwrap();
    }
    assert_eq!(
        md,
        std::fs::read_to_string(path).unwrap(),
        "EVIDENCE.md of a run that was not lost changed (UPDATE_GOLDEN=1 rewrites the file, which is the text of release 5.44)"
    );
}

// ---- the engine's name ----------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1035_the_sentences_name_the_engine_that_ran() {
    for (engine, name, other) in [
        (None, "Cline", "OpenCode"),
        (Some(Engine::OPENCODE), "OpenCode", "Cline"),
    ] {
        let w = world();
        engine_commit(
            &w,
            &[("kata/digits.py", Some(DIGITS_REPAIRED))],
            "Repair digits for a negative number",
        );
        let head = copy(&w, &[("kata/rle.py", Some(RLE_MID_EDIT))], 8);
        staged(&w);
        let (_, entries) =
            packaged(&w.p, &req(&w, &head, lost(HeadSource::Snapshot, engine))).await;
        let text = section(&evidence_md(&entries)).join("\n");
        assert!(
            text.contains(&format!("differs from {name}'s last commit"))
                && text.contains(&format!("{name} had not committed it")),
            "{text}"
        );
        assert!(!text.contains(other), "{text}");
    }
}
