//! Issue 1349: `ham review <runId> [--spec FILE]` and `ham review <runId> --findings`, through the real binary against the stand-in stage (the
//! control-api handler over an in-memory store, which keeps the real claim of an Idempotency-Key and its 422). The start form sends one detached,
//! zip-only review start per lane of the spec, each with the key of its slot as the header and the group line after the contract; a repeat starts
//! no slot that has a run, and the skeptic of each lane that delivered. Membership is read from each run's stored prompt alone. The findings form
//! starts nothing, reads every slot's zip and the reviewed run's zip, and prints one list with the skeptics' verdicts, or INCOMPLETE with why.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::store::s3;
use home::{Home, ham, ham_env, text};
use serde_json::{Value, json};
use std::io::Write;
use std::process::Output;
use support::{Fake, MODEL};

/// The base the reviewed run started from (B) and the head it delivered (P).
const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
/// The heads the lane runs and the skeptic runs deliver.
const LANE_HEAD: &str = "3f2a9c1d5b7e4a60918273645f0e1d2c3b4a5968";
const SKEPTIC_HEAD: &str = "4a5b6c7d8e9f00112233445566778899aabbccdd";
const LANES: [&str; 4] = [
    "fixture-reachability",
    "effects-on-existing",
    "behaviour-and-mutation",
    "goals-and-scope",
];
/// The file of the reviewed head the findings quote.
const CALC: &str = "def add(a, b):\n    return a + b\n\ndef div(a, b):\n    return a / b\n";
/// The words no text of the command may say about a run or a change, outside quoted worker text.
const NEVER: [&str; 4] = ["PASSED", "verified", "tested", "approved"];

/// The test's own oracle of the framing (`<len>:<field>` joined by a line feed) and its SHA-256 hex, apart from the client's code.
fn sha(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn framed(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|f| format!("{}:{f}", f.len()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The built-in spec as the client ships it, read at run time.
fn builtin_spec() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ham-core/assets/review-lanes.md"
    ))
    .unwrap()
}

/// The digests and keys of a group, by the rule of the design: spec digest, group digest, slot key.
struct Oracle {
    reviewed: String,
    spec: String,
    group: String,
}

impl Oracle {
    fn new(reviewed: &str, spec: &[u8]) -> Self {
        let spec = sha(spec);
        let group = sha(framed(&[reviewed, BASE, HEAD, &spec]).as_bytes());
        Oracle {
            reviewed: reviewed.to_string(),
            spec,
            group,
        }
    }
    fn key(&self, lane: &str, role: &str) -> String {
        format!(
            "rv-{}",
            sha(framed(&[&self.reviewed, BASE, HEAD, &self.spec, lane, role]).as_bytes())
        )
    }
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

fn api(fake: &Fake) -> ham::api::Api<ham::https::HttpsPlane> {
    ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ))
}

async fn start(fake: &Fake, body: Value, key: &str) -> String {
    let req =
        serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(body).unwrap();
    api(fake).start_direct_run(&req, key).await.unwrap().run_id
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b = format!("# v2 git bundle\n{head} refs/heads/harness/{run}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    b
}

fn changes(run: &str, head: &str, base: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let files: Vec<Value> = files
        .iter()
        .map(|(p, s)| json!({"path": p, "status": s}))
        .collect();
    json!({"schemaVersion": 1, "runId": run, "headSha": head, "base": {"kind": "commit", "sha": base},
           "total": files.len(), "omitted": 0, "files": files})
    .to_string()
    .into_bytes()
}

fn zip_of(run: &str, entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, body) in entries {
        w.start_file(format!("calc-{run}-abc1234/{name}"), opts)
            .unwrap();
        w.write_all(body).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// A run that finished and delivered `HEAD` from `BASE`, with a change record and a zip whose `src/` holds the reviewed tree.
async fn delivered(fake: &Fake, key: &str) -> String {
    let run = start(
        fake,
        json!({"prompt": "Add div", "target": {"mode": "s3-only"}, "model": MODEL}),
        key,
    )
    .await;
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(HEAD, &run));
    fake.mem.put_object(
        &ham_core::head::changes_key(&run),
        changes(&run, HEAD, BASE, &[("src/calc.py", "M")]),
    );
    fake.mem.deliverable(
        &run,
        zip_of(&run, &[("src/src/calc.py", CALC.as_bytes().to_vec())]),
    );
    run
}

fn posts(fake: &Fake) -> Vec<(Value, String)> {
    fake.mem
        .posts("/v1/direct/runs")
        .iter()
        .map(|s| {
            (
                serde_json::from_slice(&s.body).unwrap(),
                s.headers
                    .get("idempotency-key")
                    .cloned()
                    .unwrap_or_default(),
            )
        })
        .collect()
}

/// The group line of a start's prompt: the first line after the first blank line.
fn group_line(body: &Value) -> String {
    let p = body["prompt"].as_str().unwrap();
    p.split_once("\n\n")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .to_string()
}

fn says_none_of_never(o: &Output) {
    for stream in [text(&o.stdout), text(&o.stderr)] {
        for w in NEVER {
            assert!(!stream.contains(w), "{w:?} in:\n{stream}");
        }
    }
}

async fn setup(label: &str) -> (std::sync::Arc<Fake>, Home, String) {
    let fake = Fake::start().await;
    let h = home::home(&fake, label);
    assert_eq!(ham(&h, &["rules", "init"]).await.status.code(), Some(0));
    let reviewed = delivered(&fake, &format!("k-r-{label}")).await;
    (fake, h, reviewed)
}

async fn review(h: &Home, args: &[&str]) -> Output {
    let mut all = vec!["review"];
    all.extend(args);
    ham_env(h, &all, &[("HAMH_MODEL", MODEL)]).await
}

// ---- the start form ---------------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_the_built_in_spec_starts_four_lanes_detached_each_with_its_key_and_group_line() {
    let (fake, h, reviewed) = setup("i1349-four").await;
    let before = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let sent = posts(&fake)[before..].to_vec();
    assert_eq!(sent.len(), 4, "one start per lane: {}", said(&o));
    let group = Oracle::new(&reviewed, &builtin_spec());
    for (i, (body, key)) in sent.iter().enumerate() {
        let lane = LANES[i];
        assert_eq!(key, &group.key(lane, "lane"), "{lane}");
        assert!(key.starts_with("rv-") && key.len() == 67, "{key}");
        assert_eq!(body["target"], json!({"mode": "s3-only"}), "{body}");
        assert_eq!(
            body["continueFrom"],
            json!({"runId": reviewed, "headSha": HEAD}),
            "{body}"
        );
        assert_eq!(body["review"], json!({"mode": "off"}), "{body}");
        let prompt = body["prompt"].as_str().unwrap();
        assert!(
            prompt.starts_with(&ham_core::review::header_line(&reviewed, BASE, HEAD)),
            "{prompt}"
        );
        assert_eq!(
            group_line(body),
            format!(
                "Lane {lane} of review group {} (spec {})",
                group.group, group.spec
            )
        );
        assert!(body.get("tags").is_none(), "no tag is written: {body}");
    }
    // Detached: no run was followed, so no events were read.
    assert!(
        !fake.mem.seen().iter().any(|s| s.path.contains("/events")),
        "the command follows no run"
    );
    // The roster: one line per slot of the spec, the skeptics waiting for their lanes.
    let out = text(&o.stdout);
    for lane in LANES {
        assert!(
            out.lines()
                .any(|l| l.starts_with("lane ") && l.contains(lane) && l.contains("working")),
            "{lane}: {out}"
        );
        assert!(
            out.lines().any(|l| l.starts_with("skeptic ")
                && l.contains(lane)
                && l.contains(" - ")
                && l.contains("waiting")),
            "{lane}: {out}"
        );
    }
    says_none_of_never(&o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_the_same_inputs_give_the_same_request_bytes_and_the_same_runs() {
    let (fake, h, reviewed) = setup("i1349-same").await;
    // The list never shows the runs this test makes, so the repeat finds no member and sends each start again with the same key.
    fake.mem.freeze_list();
    let before = posts(&fake).len();
    let first = review(&h, &[&reviewed, "--json"]).await;
    assert_eq!(first.status.code(), Some(0), "{}", said(&first));
    let runs = fake.mem.run_ids().len();
    let second = review(&h, &[&reviewed, "--json"]).await;
    assert_eq!(second.status.code(), Some(0), "{}", said(&second));
    let all = posts(&fake)[before..].to_vec();
    let n = all.len();
    assert_eq!(n, 8, "{}", said(&second));
    assert_eq!(all[..4], all[4..], "the same request bytes and keys");
    assert_eq!(fake.mem.run_ids().len(), runs, "the stage made no new run");
    let lanes = |o: &Output| -> Vec<String> {
        let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
        v["slots"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["role"] == "lane")
            .map(|s| s["runId"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(lanes(&first), lanes(&second));
    assert_eq!(lanes(&first).len(), 4);
    let v: Value = serde_json::from_str(text(&first.stdout).trim()).unwrap();
    assert_eq!(v["reviewedRunId"], reviewed);
    assert_eq!(v["baseSha"], BASE);
    assert_eq!(v["proposedHeadSha"], HEAD);
    assert_eq!(
        v["specDigest"],
        Oracle::new(&reviewed, &builtin_spec()).spec
    );
    assert_eq!(text(&first.stdout).trim().lines().count(), 1, "one object");
}

/// Marks `run` delivered at `head`: a bundle, a change record from `from` with `files`, and a zip with `findings` as its report.
fn deliver(
    fake: &Fake,
    run: &str,
    head: &str,
    from: &str,
    files: &[(&str, &str)],
    findings: Option<&str>,
) {
    fake.mem.finish_run(run);
    fake.mem
        .put_object(&s3::verified_bundle_key(run), bundle(head, run));
    fake.mem.put_object(
        &ham_core::head::changes_key(run),
        changes(run, head, from, files),
    );
    let mut entries = vec![("src/README.md", b"x\n".to_vec())];
    if let Some(f) = findings {
        entries.push(("src/review/FINDINGS.md", f.as_bytes().to_vec()));
    }
    fake.mem.deliverable(run, zip_of(run, &entries));
}

const OWN: &[(&str, &str)] = &[("review/FINDINGS.md", "A"), (".ham/lifecycle/LOG.md", "A")];

/// The lane runs of the group in `o`'s `--json` roster, by lane name.
fn lane_runs(o: &Output) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    v["slots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["role"] == "lane")
        .map(|s| {
            (
                s["lane"].as_str().unwrap().to_string(),
                s["runId"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_repeat_starts_no_existing_slot_and_the_skeptic_of_each_delivered_lane() {
    let (fake, h, reviewed) = setup("i1349-repeat").await;
    let first = review(&h, &[&reviewed, "--json"]).await;
    assert_eq!(first.status.code(), Some(0), "{}", said(&first));
    let lanes = lane_runs(&first);
    // Lane 1 completed, lane 2 paused and lane 3 stalled: each delivered. Lane 4 works on.
    for (i, status) in ["complete", "paused", "stalled"].iter().enumerate() {
        deliver(
            &fake,
            &lanes[i].1,
            LANE_HEAD,
            HEAD,
            OWN,
            Some("## Findings\nNone\n"),
        );
        if *status != "complete" {
            fake.mem
                .set_status(&lanes[i].1, status, Some("goal-stalled: stopped"));
        }
    }
    let runs = fake.mem.run_ids().len();
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let sent = posts(&fake)[n..].to_vec();
    assert_eq!(
        sent.len(),
        3,
        "three skeptics and nothing else: {}",
        said(&o)
    );
    assert_eq!(fake.mem.run_ids().len(), runs + 3);
    let group = Oracle::new(&reviewed, &builtin_spec());
    for (i, (body, key)) in sent.iter().enumerate() {
        let (lane, run) = &lanes[i];
        assert_eq!(key, &group.key(lane, "skeptic"));
        assert_eq!(
            body["continueFrom"],
            json!({"runId": run, "headSha": LANE_HEAD}),
            "{body}"
        );
        assert_eq!(body["target"], json!({"mode": "s3-only"}));
        let prompt = body["prompt"].as_str().unwrap();
        assert!(prompt.starts_with(&ham_core::review::header_line(run, HEAD, LANE_HEAD)));
        assert!(
            prompt.contains(HEAD) && prompt.contains(LANE_HEAD),
            "{prompt}"
        );
        assert_eq!(
            group_line(body),
            format!("Skeptic of lane {lane} of review group {}", group.group)
        );
    }
    let out = text(&o.stdout);
    assert!(
        out.lines()
            .any(|l| l.starts_with("skeptic ") && l.contains(LANES[3]) && l.contains("waiting")),
        "the working lane's skeptic waits: {out}"
    );
    // A third call starts nothing: every slot that can have a run has one.
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(posts(&fake).len(), n, "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_repeat_after_the_rules_changed_stops_at_the_reused_key_and_names_what_it_sent() {
    let (fake, h, reviewed) = setup("i1349-reused").await;
    // The list never shows the runs, so the repeat sends every lane's start again; the rules changed, so its body is another request.
    fake.mem.freeze_list();
    let first = review(&h, &[&reviewed]).await;
    assert_eq!(first.status.code(), Some(0), "{}", said(&first));
    // The same bytes given as --spec are the same group: its starts go again with the same keys and the stage answers with the same runs.
    let spec = h.root.join("lanes.md");
    std::fs::write(&spec, builtin_spec()).unwrap();
    let o = review(&h, &[&reviewed, "--spec", spec.to_str().unwrap()]).await;
    assert_eq!(
        o.status.code(),
        Some(0),
        "the same bytes are the same group: {}",
        said(&o)
    );
    let rules = h.config.join("ham/rules");
    let file = std::fs::read_dir(&rules)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "md"))
        .unwrap();
    let mut text_of = std::fs::read_to_string(&file).unwrap();
    text_of.push_str("\n- One more rule.\n");
    std::fs::write(&file, text_of).unwrap();
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let sent = posts(&fake).len() - n;
    assert_eq!(
        sent,
        1,
        "the first reused key stops the command: {}",
        said(&o)
    );
    let err = text(&o.stderr);
    assert!(
        err.contains("this review group was started with other rules, skills or settings, so nothing more was started"),
        "{err}"
    );
    assert!(
        err.contains("change the spec to start a new group"),
        "{err}"
    );
    says_none_of_never(&o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_the_422_names_each_start_this_invocation_already_sent() {
    let (fake, h, reviewed) = setup("i1349-reused-after").await;
    fake.mem.freeze_list();
    // Only the second lane of the spec was started before, with other rules: the first lane starts now, then the second is refused.
    let two = "## first\nIs the first thing right?\n## second\nIs the second thing right?\n";
    let spec = h.root.join("two.md");
    std::fs::write(&spec, two).unwrap();
    let key = Oracle::new(&reviewed, two.as_bytes()).key("second", "lane");
    let planted = start(
        &fake,
        json!({"prompt": "another request", "target": {"mode": "s3-only"}, "model": MODEL,
               "continueFrom": {"runId": reviewed}}),
        &key,
    )
    .await;
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed, "--spec", spec.to_str().unwrap()]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let sent = posts(&fake)[n..].to_vec();
    assert_eq!(sent.len(), 2, "{}", said(&o));
    let first_run = fake
        .mem
        .run_ids()
        .into_iter()
        .find(|id| *id != planted && *id != reviewed)
        .unwrap();
    let err = text(&o.stderr);
    assert!(err.contains("nothing more was started"), "{err}");
    assert!(err.contains(&first_run), "names the start it sent: {err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_spec_file_replaces_the_built_in_lanes() {
    let (fake, h, reviewed) = setup("i1349-spec").await;
    let spec = h.root.join("lanes.md");
    std::fs::write(
        &spec,
        "# My review\n\n## security\nLook for injection.\n## docs\nAre the docs true?\n",
    )
    .unwrap();
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed, "--spec", spec.to_str().unwrap()]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let sent = posts(&fake)[n..].to_vec();
    let lines: Vec<String> = sent.iter().map(|(b, _)| group_line(b)).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("Lane security of review group "));
    assert!(lines[1].starts_with("Lane docs of review group "));
    assert!(
        sent[0].0["prompt"]
            .as_str()
            .unwrap()
            .contains("Look for injection.")
    );
    for lane in LANES {
        assert!(!text(&o.stdout).contains(lane), "{lane}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_bad_spec_or_run_id_is_a_usage_error_before_any_call() {
    let (fake, h, reviewed) = setup("i1349-badspec").await;
    let n = fake.mem.seen().len();
    for (label, body) in [
        ("none", "Only words.\n"),
        ("empty", "## a\n\n## b\nTwo.\n"),
        ("repeated", "## a\nOne.\n## a\nTwo.\n"),
        ("skeptics", "## a\nOne.\n## skeptic\nx\n## skeptic\ny\n"),
        ("space", "## a b\nOne.\n"),
    ] {
        let f = h.root.join(format!("{label}.md"));
        std::fs::write(&f, body).unwrap();
        for extra in [None, Some("--findings")] {
            let mut args = vec![reviewed.as_str(), "--spec", f.to_str().unwrap()];
            args.extend(extra);
            let o = review(&h, &args).await;
            assert_eq!(o.status.code(), Some(2), "{label}: {}", said(&o));
            // The refusal says what is wrong with the spec, so a person can fix it.
            assert!(text(&o.stderr).contains("--spec"), "{label}: {}", said(&o));
        }
    }
    let missing = h.root.join("missing.md");
    let o = review(&h, &[&reviewed, "--spec", missing.to_str().unwrap()]).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(text(&o.stderr).contains("missing.md"), "{}", said(&o));
    for argv in [
        vec!["not-a-run"],
        vec![reviewed.as_str(), "--spec", "a.md", "--spec", "b.md"],
        vec![reviewed.as_str(), "--lanes"],
    ] {
        let o = review(&h, &argv).await;
        assert_eq!(o.status.code(), Some(2), "{argv:?}: {}", said(&o));
    }
    assert_eq!(fake.mem.seen().len(), n, "no call was made");
}

// ---- membership and the roster -----------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_membership_comes_from_the_stored_prompt_never_a_tag_and_two_runs_are_ambiguous() {
    let (fake, h, reviewed) = setup("i1349-members").await;
    let group = Oracle::new(&reviewed, &builtin_spec());
    // A lane's prompt as the design writes it: the review contract, then the group line and the question after a blank line.
    let prompt_of = |lane: &str, digest: &str, spec: &str, from: &str| {
        let text = format!("Lane {lane} of review group {digest} (spec {spec})\nThe question.");
        ham_core::review::prompt(from, BASE, HEAD, &text)
    };
    let follow = |prompt: String, from: &str| json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": MODEL, "continueFrom": {"runId": from}});
    let right = |lane: &str| prompt_of(lane, &group.group, &group.spec, &reviewed);
    // Lane 0: two runs with the right prompt (another key each): the slot is ambiguous.
    let a = start(&fake, follow(right(LANES[0]), &reviewed), "k-a").await;
    let b = start(&fake, follow(right(LANES[0]), &reviewed), "k-b").await;
    // Lane 1: a run of another group (another digest), one with the role of a skeptic, one with the line placed later, and one with only a tag.
    let other = "0".repeat(64);
    start(
        &fake,
        follow(
            prompt_of(LANES[1], &other, &group.spec, &reviewed),
            &reviewed,
        ),
        "k-c",
    )
    .await;
    let as_skeptic = ham_core::review::prompt(
        &reviewed,
        BASE,
        HEAD,
        &format!(
            "Skeptic of lane {} of review group {}\nRefute.",
            LANES[1], group.group
        ),
    );
    start(&fake, follow(as_skeptic, &reviewed), "k-g").await;
    let line = format!(
        "Lane {} of review group {} (spec {})",
        LANES[1], group.group, group.spec
    );
    let later = ham_core::review::prompt(&reviewed, BASE, HEAD, &format!("First words.\n{line}"));
    start(&fake, follow(later, &reviewed), "k-d").await;
    let mut tagged = follow(
        prompt_of(LANES[1], &other, &group.spec, &reviewed),
        &reviewed,
    );
    tagged["tags"] = json!([
        format!("topic:{}", LANES[1]),
        format!("topic:{}", &group.group[..12])
    ]);
    start(&fake, tagged, "k-e").await;
    // Lane 2: the right prompt with another lane's name, and the right prompt continuing another run than the one the header names.
    start(
        &fake,
        follow(right(LANES[3]).replace(LANES[3], "no-such-lane"), &reviewed),
        "k-h",
    )
    .await;
    let elsewhere = delivered(&fake, "k-elsewhere").await;
    start(&fake, follow(right(LANES[2]), &elsewhere), "k-f").await;
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let sent = posts(&fake)[n..].to_vec();
    let started: Vec<String> = sent.iter().map(|(b, _)| group_line(b)).collect();
    assert_eq!(started.len(), 3, "lanes 1 to 3 had no member: {started:?}");
    for (i, l) in started.iter().enumerate() {
        assert!(l.starts_with(&format!("Lane {} ", LANES[i + 1])), "{l}");
    }
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    let slot0 = v["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["role"] == "lane" && s["lane"] == LANES[0])
        .unwrap();
    assert_eq!(slot0["state"], "ambiguous", "{slot0}");
    let ids: Vec<&str> = slot0["runIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&a.as_str()) && ids.contains(&b.as_str()),
        "{slot0}"
    );
    // The text form prints both ids; no skeptic is started for an ambiguous slot even when both runs delivered.
    deliver(&fake, &a, LANE_HEAD, HEAD, OWN, Some("## Findings\nNone\n"));
    deliver(&fake, &b, LANE_HEAD, HEAD, OWN, Some("## Findings\nNone\n"));
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    let out = text(&o.stdout);
    assert!(
        out.contains(&format!("ambiguous ({a}, {b})"))
            || out.contains(&format!("ambiguous ({b}, {a})")),
        "{out}"
    );
    assert_eq!(posts(&fake).len(), n, "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_detail_that_cannot_be_read_is_an_error_never_an_empty_slot() {
    let (fake, h, reviewed) = setup("i1349-unread").await;
    let first = review(&h, &[&reviewed]).await;
    assert_eq!(first.status.code(), Some(0), "{}", said(&first));
    fake.faults
        .run_get_500
        .store(1000, std::sync::atomic::Ordering::SeqCst);
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert_eq!(
        posts(&fake).len(),
        n,
        "nothing is started on a read that failed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_run_without_a_change_record_starts_no_review_group() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1349-norecord");
    let run = start(
        &fake,
        json!({"prompt": "Add div", "target": {"mode": "s3-only"}, "model": MODEL}),
        "k-norecord",
    )
    .await;
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(HEAD, &run));
    let n = posts(&fake).len();
    for extra in [None, Some("--findings")] {
        let mut args = vec![run.as_str()];
        args.extend(extra);
        let o = review(&h, &args).await;
        assert_eq!(o.status.code(), Some(1), "{}", said(&o));
        assert!(text(&o.stderr).contains("no change record"), "{}", said(&o));
    }
    assert_eq!(posts(&fake).len(), n);
}

// ---- the findings form -------------------------------------------------------------------------------------------------------------------

/// A report under the four headings with these record lines under Findings.
fn report(records: &[String]) -> String {
    format!(
        "# Review\n\n## Files and lines examined\n\nsrc/calc.py:1-5\n\n## Findings\n\nSome prose.\n{}\n## Evidence\n\nRead the file.\n\n## Coverage gaps\n\nNone\n",
        records.concat()
    )
}

fn finding(id: &str, sev: &str, file: &str, line: u32, quote: &str) -> String {
    let rec = json!({"id": id, "severity": sev, "file": file, "line": line, "revision": HEAD, "quote": quote});
    format!("FINDING {rec}\n")
}

fn verdict(id: &str, word: &str, reason: &str) -> String {
    format!(
        "VERDICT {}\n",
        json!({"id": id, "verdict": word, "reason": reason})
    )
}

/// The group of `reviewed` with `lanes` reports (one per lane of a two-lane spec) and `skeptics` reports, each delivered; returns the spec file.
async fn group_with(
    fake: &Fake,
    h: &Home,
    reviewed: &str,
    lanes: &[Option<String>],
    skeptics: &[Option<String>],
) -> std::path::PathBuf {
    let spec = h.root.join("two.md");
    std::fs::write(&spec, "## one\nFirst question.\n## two\nSecond question.\n").unwrap();
    let o = review(h, &[reviewed, "--spec", spec.to_str().unwrap(), "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let runs = lane_runs(&o);
    for (i, r) in lanes.iter().enumerate() {
        if let Some(text) = r {
            deliver(fake, &runs[i].1, LANE_HEAD, HEAD, OWN, Some(text));
        }
    }
    if skeptics.is_empty() {
        return spec;
    }
    let o = review(h, &[reviewed, "--spec", spec.to_str().unwrap(), "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    for (i, r) in skeptics.iter().enumerate() {
        let lane = runs[i].0.as_str();
        let id = v["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == "skeptic" && s["lane"] == lane)
            .and_then(|s| s["runId"].as_str())
            .map(str::to_string);
        if let (Some(id), Some(text)) = (id, r) {
            deliver(fake, &id, SKEPTIC_HEAD, LANE_HEAD, OWN, Some(text));
        }
    }
    spec
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_zero_findings_with_delivered_skeptics_is_complete() {
    let (fake, h, reviewed) = setup("i1349-zero").await;
    let empty = report(&[]);
    let spec = group_with(
        &fake,
        &h,
        &reviewed,
        &[Some(empty.clone()), Some(empty.clone())],
        &[Some(empty.clone()), Some(empty)],
    )
    .await;
    let o = review(
        &h,
        &[&reviewed, "--findings", "--spec", spec.to_str().unwrap()],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert!(
        text(&o.stdout)
            .trim_end()
            .ends_with("0 findings from 2 lanes; every lane and skeptic delivered"),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_findings_lists_every_finding_with_its_quotation_mark_and_verdict() {
    let (fake, h, reviewed) = setup("i1349-findings").await;
    let one = report(&[
        finding("F1", "high", "src/calc.py", 5, "    return a / b"),
        finding("F2", "medium", "src/calc.py", 1, "    return a + b"),
        finding("F3", "low", "src/calc.py", 4, "def mul(a, b):"),
        finding("F4", "low", "src/missing.py", 1, "x"),
        finding("F5", "low", "../etc/passwd", 1, "x"),
    ]);
    let two = report(&[]);
    let sk1 = report(&[
        verdict("F1", "stands", "line 5 divides by b unchecked"),
        verdict("F2", "refuted", "line 2 is fine"),
        verdict("F3", "unsure", "no mul here"),
        verdict("F4", "stands", "x"),
        verdict("F5", "refuted", "x"),
    ]);
    let lanes = [Some(one), Some(two.clone())];
    let spec = group_with(&fake, &h, &reviewed, &lanes, &[Some(sk1), Some(two)]).await;
    let spec_arg = spec.to_str().unwrap();
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed, "--findings", "--spec", spec_arg]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(posts(&fake).len(), n, "the findings form starts nothing");
    let out = text(&o.stdout);
    for words in [
        "lane one F1 high src/calc.py:5",
        "found at the named line",
        "verdict: stands",
        "line 5 divides by b unchecked",
        "found at another line (2)",
        "verdict: refuted",
        "not found",
        "verdict: unsure",
        "unavailable",
        HEAD,
        ham_core::review::NOT_APPROVAL,
    ] {
        assert!(out.contains(words), "{words:?} is not in:\n{out}");
    }
    let last = out.trim_end().lines().last().unwrap();
    let g = Oracle::new(&reviewed, &std::fs::read(&spec).unwrap());
    assert_eq!(
        last,
        format!(
            "review group {}: 5 findings from 2 lanes; every lane and skeptic delivered",
            g.group
        )
    );
    let j = review(&h, &[&reviewed, "--findings", "--spec", spec_arg, "--json"]).await;
    assert_eq!(j.status.code(), Some(0), "{}", said(&j));
    let body = text(&j.stdout);
    assert_eq!(
        body.trim().lines().count(),
        1,
        "one object and nothing else: {body}"
    );
    let v: Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(v["schema"], "ham-review-group-findings");
    assert_eq!(v["schemaVersion"], 1);
    assert_eq!(v["incomplete"], false);
    assert_eq!(v["groupDigest"], g.group);
    assert_eq!(v["findings"].as_array().unwrap().len(), 5);
    let f1 = &v["findings"][0];
    for (k, want) in [
        ("lane", json!("one")),
        ("id", json!("F1")),
        ("severity", json!("high")),
        ("file", json!("src/calc.py")),
        ("line", json!(5)),
        ("revision", json!(HEAD)),
        ("quote", json!("    return a / b")),
        ("verdict", json!("stands")),
    ] {
        assert_eq!(f1[k], want, "{k}: {f1}");
    }
    assert_eq!(f1["quotation"]["mark"], "at-line");
    assert_eq!(v["findings"][1]["quotation"]["line"], 2);
    assert_eq!(v["findings"][2]["quotation"]["mark"], "not-found");
    assert_eq!(v["findings"][3]["quotation"]["mark"], "unavailable");
    assert_eq!(v["findings"][4]["quotation"]["mark"], "unavailable");
    assert_eq!(v["note"], ham_core::review::NOT_APPROVAL);
    says_none_of_never(&o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_findings_of_a_review_that_is_not_done_are_incomplete_and_keep_what_is_there() {
    let (fake, h, reviewed) = setup("i1349-incomplete").await;
    // Lane one delivered a finding and works no further; its skeptic has not started (it waits). Lane two works.
    let one = report(&[finding("F1", "high", "src/calc.py", 5, "    return a / b")]);
    let spec = group_with(&fake, &h, &reviewed, &[Some(one), None], &[]).await;
    let n = posts(&fake).len();
    let o = review(
        &h,
        &[&reviewed, "--findings", "--spec", spec.to_str().unwrap()],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert_eq!(posts(&fake).len(), n, "the findings form starts nothing");
    let out = text(&o.stdout);
    assert!(
        out.contains("lane one F1 high src/calc.py:5"),
        "partial findings are kept: {out}"
    );
    assert!(out.contains("verdict: none"), "{out}");
    let last = out.trim_end().lines().last().unwrap();
    assert!(last.starts_with("INCOMPLETE: "), "{last}");
    for words in [
        "lane two",
        "working",
        "skeptic of lane one",
        "not started",
        "F1",
    ] {
        assert!(last.contains(words), "{words:?} is not in: {last}");
    }
    says_none_of_never(&o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_bad_records_and_ended_slots_make_the_review_incomplete_with_each_reason() {
    let (fake, h, reviewed) = setup("i1349-bad").await;
    // Lane one: a malformed FINDING, a duplicate id, and a report that lacks the Evidence heading; its skeptic gives F1 two verdicts and F2
    // none. Lane two: changed a path outside review/ and .ham/; its skeptic ended without delivering.
    let one = report(&[
        finding("F1", "high", "src/calc.py", 5, "    return a / b"),
        finding("F1", "low", "src/calc.py", 1, "def add(a, b):"),
        finding("F2", "low", "src/calc.py", 1, "def add(a, b):"),
        "FINDING {not json\n".to_string(),
    ])
    .replace("## Evidence", "## Proof");
    let two = report(&[]);
    let sk1 = report(&[verdict("F1", "stands", "a"), verdict("F1", "refuted", "b")]);
    let spec = h.root.join("two.md");
    std::fs::write(&spec, "## one\nFirst question.\n## two\nSecond question.\n").unwrap();
    let spec_arg = spec.to_str().unwrap().to_string();
    let o = review(&h, &[&reviewed, "--spec", &spec_arg, "--json"]).await;
    let runs = lane_runs(&o);
    deliver(&fake, &runs[0].1, LANE_HEAD, HEAD, OWN, Some(&one));
    let mut outside = OWN.to_vec();
    outside.push(("src/calc.py", "M"));
    deliver(&fake, &runs[1].1, LANE_HEAD, HEAD, &outside, Some(&two));
    let o = review(&h, &[&reviewed, "--spec", &spec_arg, "--json"]).await;
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    let sk = |lane: &str| -> String {
        v["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == "skeptic" && s["lane"] == lane)
            .and_then(|s| s["runId"].as_str())
            .unwrap()
            .to_string()
    };
    deliver(&fake, &sk("one"), SKEPTIC_HEAD, LANE_HEAD, OWN, Some(&sk1));
    fake.mem.set_status(&sk("two"), "blocked", None);
    let o = review(&h, &[&reviewed, "--findings", "--spec", &spec_arg]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = text(&o.stdout);
    let last = out.trim_end().lines().last().unwrap();
    assert!(last.starts_with("INCOMPLETE: "), "{last}");
    for words in [
        "Evidence",
        "src/calc.py",
        "cannot be read",
        "share the id F1",
        "F1 of lane one has 2 verdicts",
        "F2 of lane one has no verdict",
        "ended without delivering (blocked)",
    ] {
        assert!(last.contains(words), "{words:?} is not in: {last}");
    }
    // The readable findings are still printed.
    assert!(out.contains("lane one F2 low src/calc.py:1"), "{out}");
    let j = review(
        &h,
        &[&reviewed, "--findings", "--spec", &spec_arg, "--json"],
    )
    .await;
    assert_eq!(j.status.code(), Some(1), "{}", said(&j));
    let v: Value = serde_json::from_str(text(&j.stdout).trim()).unwrap();
    assert_eq!(v["incomplete"], true);
    assert!(v["reasons"].as_array().unwrap().len() >= 7, "{v}");
    says_none_of_never(&o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_worker_quotation_with_escape_sequences_reaches_the_terminal_sanitized() {
    let (fake, h, reviewed) = setup("i1349-escape").await;
    let one = report(&[finding(
        "F1",
        "low",
        "src/calc.py",
        1,
        "def add\u{1b}]0;owned\u{7}(a, b):",
    )]);
    let sk = report(&[verdict("F1", "refuted", "\u{1b}[31mred\u{1b}[0m")]);
    let empty = report(&[]);
    let spec = group_with(
        &fake,
        &h,
        &reviewed,
        &[Some(one), Some(empty.clone())],
        &[Some(sk), Some(empty)],
    )
    .await;
    let o = review(
        &h,
        &[&reviewed, "--findings", "--spec", spec.to_str().unwrap()],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = text(&o.stdout);
    assert!(!out.contains('\u{1b}') && !out.contains('\u{7}'), "{out:?}");
    assert!(out.contains("red"), "{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_missing_lane_run_is_incomplete() {
    let (_fake, h, reviewed) = setup("i1349-missing").await;
    let o = review(&h, &[&reviewed, "--findings"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let last = text(&o.stdout)
        .trim_end()
        .lines()
        .last()
        .unwrap()
        .to_string();
    assert!(last.starts_with("INCOMPLETE: "), "{last}");
    for lane in LANES {
        assert!(last.contains(&format!("lane {lane}")), "{lane}: {last}");
    }
    assert!(last.contains("not started"), "{last}");
    says_none_of_never(&o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_start_the_stage_refuses_is_said_and_the_rest_go_on_with_exit_1() {
    let (fake, h, reviewed) = setup("i1349-refused").await;
    // The stage lacks the model of the starts: every lane start is refused, each is named, and the command exits 1.
    *fake.faults.lacks_model.lock().unwrap() = Some(MODEL.to_string());
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert_eq!(
        posts(&fake).len() - n,
        4,
        "each lane was tried once: {}",
        said(&o)
    );
    let err = text(&o.stderr);
    for lane in LANES {
        assert!(
            err.contains(&format!("the start of the lane {lane} failed")),
            "{lane}: {err}"
        );
    }
    assert!(
        text(&o.stdout)
            .lines()
            .any(|l| l.starts_with("lane ") && l.contains("not started")),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_the_message_box_runs_both_forms_in_process() {
    use ham::cli::{ExecContext, run_captured};
    let (fake, h, reviewed) = setup("i1349-box").await;
    let cfg = ham_core::config::parse_config(
        &std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap(),
    )
    .unwrap();
    let api = api(&fake);
    let (config, root) = (h.config.display().to_string(), h.root.display().to_string());
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(root.clone()),
        "HAMH_MODEL" => Some(MODEL.to_string()),
        _ => None,
    };
    let ctx = ExecContext {
        api: &api,
        cfg: &cfg,
        downloads: &h.downloads,
        chunk: 16 << 20,
        env: &env,
        stdin: None,
    };
    let parse = |w: &[&str]| ham_core::command::parse(w).unwrap();
    // A spec that cannot be read is a usage error there too, before any call.
    let missing = h.root.join("missing.md").display().to_string();
    let out = run_captured(&parse(&["review", &reviewed, "--spec", &missing]), &ctx).await;
    assert_eq!(out.code, 2, "{}", out.stderr_text());
    // The start form starts the four lanes; the findings form then lists an incomplete group.
    let n = posts(&fake).len();
    let out = run_captured(&parse(&["review", &reviewed]), &ctx).await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    assert_eq!(posts(&fake).len() - n, 4);
    let out = run_captured(&parse(&["review", &reviewed, "--findings"]), &ctx).await;
    assert_eq!(out.code, 1, "{}", out.stderr_text());
    assert!(
        out.stdout_text().contains("INCOMPLETE: "),
        "{}",
        out.stdout_text()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_skeptic_of_a_lane_whose_head_route_fails_is_not_started_and_said() {
    let (fake, h, reviewed) = setup("i1349-lanehead").await;
    let first = review(&h, &[&reviewed, "--json"]).await;
    let lanes = lane_runs(&first);
    // Lane 1 delivered but its change record is gone: its skeptic cannot be bound to a base, so it is named and not started.
    fake.mem.finish_run(&lanes[0].1);
    fake.mem.put_object(
        &s3::verified_bundle_key(&lanes[0].1),
        bundle(LANE_HEAD, &lanes[0].1),
    );
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert_eq!(posts(&fake).len(), n, "{}", said(&o));
    assert!(
        text(&o.stderr).contains(&format!("skeptic of lane {}", LANES[0])),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1349_a_reviewed_run_without_a_zip_makes_each_quotation_unavailable_and_the_list_incomplete()
 {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1349-nozip");
    assert_eq!(ham(&h, &["rules", "init"]).await.status.code(), Some(0));
    // A delivered run with a bundle and a change record and no zip artifact.
    let reviewed = start(
        &fake,
        json!({"prompt": "Add div", "target": {"mode": "s3-only"}, "model": MODEL}),
        "k-nozip",
    )
    .await;
    fake.mem.finish_run(&reviewed);
    fake.mem
        .put_object(&s3::verified_bundle_key(&reviewed), bundle(HEAD, &reviewed));
    fake.mem.put_object(
        &ham_core::head::changes_key(&reviewed),
        changes(&reviewed, HEAD, BASE, &[("src/calc.py", "M")]),
    );
    let one = report(&[finding("F1", "high", "src/calc.py", 5, "    return a / b")]);
    let sk = report(&[verdict("F1", "stands", "line 5")]);
    let empty = report(&[]);
    let lanes = [Some(one), Some(empty.clone())];
    let spec = group_with(&fake, &h, &reviewed, &lanes, &[Some(sk), Some(empty)]).await;
    let o = review(
        &h,
        &[&reviewed, "--findings", "--spec", spec.to_str().unwrap()],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = text(&o.stdout);
    assert!(out.contains("lane one F1 high src/calc.py:5"), "{out}");
    assert!(
        out.contains("quotation: unavailable (the reviewed run's zip cannot be read"),
        "{out}"
    );
    let last = out.trim_end().lines().last().unwrap();
    assert!(
        last.starts_with("INCOMPLETE: ") && last.contains(&format!("the zip of run {reviewed}")),
        "{last}"
    );
}

// ---- the review of issue 1349 -------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1349fix_the_skeptic_of_an_ended_lane_is_not_due() {
    let (fake, h, reviewed) = setup("d1349fix-notdue").await;
    let spec = h.root.join("two.md");
    std::fs::write(&spec, "## one\nFirst question.\n## two\nSecond question.\n").unwrap();
    let spec_arg = spec.to_str().unwrap().to_string();
    let n = posts(&fake).len();
    let first = review(&h, &[&reviewed, "--spec", &spec_arg, "--json"]).await;
    assert_eq!(first.status.code(), Some(0), "{}", said(&first));
    let lanes = lane_runs(&first);
    // Lane one ended without delivering; lane two has a second run with the same prompt (another key), so its slot is ambiguous.
    fake.mem.set_status(&lanes[0].1, "blocked", None);
    let (body, _) = posts(&fake)[n + 1].clone();
    start(&fake, body, "k-dup").await;
    let n = posts(&fake).len();
    let o = review(&h, &[&reviewed, "--spec", &spec_arg]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(posts(&fake).len(), n, "no skeptic is due: {}", said(&o));
    let out = text(&o.stdout);
    assert!(
        out.lines()
            .any(|l| l == "skeptic one - not due (lane ended)"),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l == "skeptic two - not due (lane ambiguous)"),
        "{out}"
    );
    // The findings list names each lane's own cause and leaves the skeptics of those lanes out of its reasons.
    let o = review(&h, &[&reviewed, "--findings", "--spec", &spec_arg]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = text(&o.stdout);
    let last = out.trim_end().lines().last().unwrap();
    assert!(last.starts_with("INCOMPLETE: "), "{last}");
    assert!(
        last.contains("lane one is ended without delivering (blocked)"),
        "{last}"
    );
    assert!(last.contains("lane two is ambiguous ("), "{last}");
    assert!(!last.contains("skeptic of lane"), "{last}");
    assert!(!last.contains("waiting"), "{last}");
    let j = review(
        &h,
        &[&reviewed, "--findings", "--spec", &spec_arg, "--json"],
    )
    .await;
    let v: Value = serde_json::from_str(text(&j.stdout).trim()).unwrap();
    let state = |lane: &str| {
        v["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == "skeptic" && s["lane"] == lane)
            .unwrap()["state"]
            .clone()
    };
    assert_eq!(state("one"), "not-due", "{v}");
    assert_eq!(state("two"), "not-due", "{v}");
    says_none_of_never(&o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1349fix_a_findings_heading_the_records_reader_does_not_see_is_incomplete() {
    // The heading check and the reader of the records follow one rule: `##Findings` (no space) and a `## Findings` inside a fenced code block
    // are no heading, so the report lacks its Findings heading and the list is incomplete; its FINDING lines are never dropped in silence.
    for (label, lane) in [
        (
            "d1349fix-nospace",
            report(&[finding("F1", "high", "src/calc.py", 5, "    return a / b")])
                .replace("## Findings", "##Findings"),
        ),
        (
            "d1349fix-fenced",
            report(&[finding("F1", "high", "src/calc.py", 5, "    return a / b")])
                .replace("## Findings", "```md\n## Findings\n```"),
        ),
    ] {
        let (fake, h, reviewed) = setup(label).await;
        let empty = report(&[]);
        let spec = group_with(
            &fake,
            &h,
            &reviewed,
            &[Some(lane), Some(empty.clone())],
            &[Some(empty.clone()), Some(empty)],
        )
        .await;
        let o = review(
            &h,
            &[&reviewed, "--findings", "--spec", spec.to_str().unwrap()],
        )
        .await;
        assert_eq!(o.status.code(), Some(1), "{label}: {}", said(&o));
        let out = text(&o.stdout);
        let last = out.trim_end().lines().last().unwrap();
        assert!(
            last.starts_with("INCOMPLETE: ")
                && last.contains("lane one")
                && last.contains("lacks the heading Findings"),
            "{label}: {last}"
        );
        says_none_of_never(&o);
    }
}
