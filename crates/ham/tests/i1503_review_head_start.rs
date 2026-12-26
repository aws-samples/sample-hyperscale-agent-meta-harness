//! Issue 1503, through the real binary against the stand-in stage (the control-api handler over an in-memory store, which records every
//! call), as `i1437_review_start_commit.rs` does: `ham continue <runId> --review --head <commit>` reviews a later commit of the run's own
//! repository. The start names the run and its delivered head, the run's own branch and the commit; `ham watch`, `ham pull` and `--json`
//! name the base and the head that are reviewed; each refusal starts nothing and says why; and without the option the start's bytes are
//! the ones of the release before (`support/i1503-review-start.json`, captured from it).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::Output;
use support::{AKID, Fake, MODEL, REGION, SECRET, TOKEN};

const REPO: &str = "cc:hamh-e2e-skills";
/// The base of the delivered run's change record, the head it delivered and the merge a pipeline made on its branch.
const BASE: &str = "2222222222222222222222222222222222222222";
const HEAD: &str = "c20355ae3600aaaabbbbccccddddeeeeffff0000";
const MERGE: &str = "4c1e0b9a8d7f6e5d4c3b2a1908f7e6d5c4b3a291";
const OTHER: &str = "9795a3ba2273bbbbccccddddeeeeffff00001111";
const REVIEW_HEAD: &str = "3f2a9c1d5b7e4a60918273645f0e1d2c3b4a5968";
const FINDINGS: &str = "# Review\n\n## Files and lines examined\n\nsrc/calc.py:1-40\n\n## Findings\n\nNone\n\n## Evidence\n\n`pytest -q` printed 3 passed.\n\n## Coverage gaps\n\nNone\n";

struct Home {
    root: support::Scratch,
}

impl Home {
    fn downloads(&self) -> PathBuf {
        self.root.join("downloads")
    }
}

fn home(fake: &Fake, label: &str) -> Home {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    Home { root }
}

async fn ham(h: &Home, args: &[&str]) -> Output {
    ham_with(h, args, &[]).await
}

async fn ham_with(h: &Home, args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", &h.root)
        .env("HOME", &h.root)
        .env("HAMH_DOWNLOAD_DIR", h.downloads())
        .env("AWS_CONFIG_FILE", h.root.join("aws-config"))
        .env(
            "AWS_SHARED_CREDENTIALS_FILE",
            h.root.join("aws-credentials"),
        )
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .envs(vars.iter().copied());
    cmd.stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn api(fake: &Fake) -> ham::api::Api<ham::https::HttpsPlane> {
    ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(REGION, support::creds()),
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
        w.start_file(format!("python-calc-{run}-abc1234/{name}"), opts)
            .unwrap();
        w.write_all(body).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// A run on `target` that finished and delivered `HEAD` from `BASE`.
async fn delivered(fake: &Fake, target: Value) -> String {
    fake.mem.allow_repo(REPO);
    let body = json!({"prompt": "Add a percent_change function", "target": target, "model": MODEL});
    let run = start(fake, body, "k-reviewed").await;
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(HEAD, &run));
    let files = [("src/calc.py", "M")];
    fake.mem.put_object(
        &ham_core::head::changes_key(&run),
        changes(&run, HEAD, BASE, &files),
    );
    run
}

fn on_repo() -> Value {
    json!({"mode": "repo", "repo": REPO})
}

/// The run's branch in the repository holds `tip`, and `git bundle create <branch> ^<delivered>` leaves out `needs`.
fn branch_holds(fake: &Fake, run: &str, tip: &str, needs: &[&str]) {
    let needs = needs.iter().map(|n| (*n).to_string()).collect();
    let mut g = fake.mem.inner.lock().unwrap();
    g.held_branches
        .insert(format!("harness/{run}"), (tip.to_string(), needs));
}

fn posts(fake: &Fake) -> Vec<Vec<u8>> {
    let sent = fake.mem.posts("/v1/direct/runs");
    sent.into_iter().map(|s| s.body).collect()
}

async fn review(h: &Home, run: &str, extra: &[&str]) -> Output {
    let mut args = vec!["continue", run, "--review", "--no-rules", "--no-skills"];
    args.extend(["--model", MODEL, "--no-follow"]);
    args.extend(extra);
    ham(h, &args).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1503_without_the_option_the_start_is_byte_for_byte_the_one_before() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1503-golden");
    let run = delivered(&fake, on_repo()).await;
    let o = review(&h, &run, &["Look at the error paths.", "--json"]).await;
    assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
    let sent = String::from_utf8(posts(&fake).pop().unwrap()).unwrap();
    let sent = sent.replace(&run, "<runId>");
    let golden = include_str!("support/i1503-review-start.json");
    assert_eq!(sent, golden.trim_end());
    let first: Value = serde_json::from_str(out(&o).lines().next().unwrap()).unwrap();
    for member in ["baseRef", "requiredBaseSha", "review"] {
        assert!(first.get(member).is_none(), "{member}: {first}");
    }
    // Nothing more is read for it: the head route alone, then the one start.
    let reads = fake.mem.seen();
    let of_run = reads
        .iter()
        .filter(|s| s.method == "GET" && s.path.contains(&run));
    assert_eq!(of_run.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1503_a_merge_on_the_runs_branch_is_reviewed_and_every_command_names_base_and_head() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1503-merge");
    let run = delivered(&fake, on_repo()).await;
    branch_holds(&fake, &run, MERGE, &[HEAD, BASE]);
    let before = posts(&fake).len();
    let o = review(&h, &run, &["--head", MERGE, "--json"]).await;
    assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
    let sent = posts(&fake);
    assert_eq!(sent.len(), before + 1, "one start");
    let b: Value = serde_json::from_slice(&sent[before]).unwrap();
    assert_eq!(b["target"], json!({"mode": "s3-only"}), "{b}");
    let from = json!({"runId": run, "headSha": HEAD});
    assert_eq!(b["continueFrom"], from, "{b}");
    assert_eq!(b["baseRef"], format!("harness/{run}"), "{b}");
    assert_eq!(b["requiredBaseSha"], MERGE, "{b}");
    assert_eq!(b["review"], json!({"mode": "off"}), "{b}");
    let prompt = b["prompt"].as_str().unwrap();
    let header = format!("Review of run {run}: base {BASE}, proposed head {MERGE}.");
    assert_eq!(prompt.lines().next(), Some(header.as_str()), "{prompt}");
    for words in [
        format!("git diff {BASE} {MERGE}"),
        format!("run {run} delivered {HEAD}"),
        format!("Your checkout starts at {MERGE}"),
    ] {
        assert!(prompt.contains(&words), "{words}: {prompt}");
    }
    assert!(!prompt.contains(&format!("{BASE} {HEAD}")), "{prompt}");
    let first: Value = serde_json::from_str(out(&o).lines().next().unwrap()).unwrap();
    let named = json!({"runId": run, "baseSha": BASE, "headSha": MERGE});
    assert_eq!(first["review"], named, "{first}");
    let v = first["runId"].as_str().unwrap().to_string();
    let kept = fake.mem.stored_request_of(&v);
    assert_eq!(kept["continueFrom"]["headSha"], MERGE, "{kept}");

    // ham watch, in both forms.
    let line = format!("review of run {run}: base {BASE}, head {MERGE}");
    let o = ham(&h, &["watch", &v, "--once"]).await;
    assert!(out(&o).lines().any(|l| l == line), "{}", out(&o));
    let o = ham(&h, &["watch", &v, "--once", "--json"]).await;
    let view: Value = serde_json::from_str(out(&o).trim()).unwrap();
    assert_eq!(view["run"]["review"], named, "{view}");

    // The review run delivers; ham pull names both commits too, and so does the findings record.
    fake.mem.finish_run(&v);
    fake.mem
        .put_object(&s3::verified_bundle_key(&v), bundle(REVIEW_HEAD, &v));
    let files = [("review/FINDINGS.md", "A")];
    fake.mem.put_object(
        &ham_core::head::changes_key(&v),
        changes(&v, REVIEW_HEAD, MERGE, &files),
    );
    let evidence = json!({"schemaVersion": 1, "runId": v, "outcome": "reported_done", "label": "Cline reported done",
        "summary": {"schemaVersion": 1, "runId": v, "model": {"id": MODEL}, "engine": {"name": "cline"}, "git": {"baseSha": MERGE}}});
    let entries = [
        ("evidence/direct.json", evidence.to_string().into_bytes()),
        ("src/review/FINDINGS.md", FINDINGS.as_bytes().to_vec()),
    ];
    fake.mem.deliverable(&v, zip_of(&v, &entries));
    let o = ham(&h, &["pull", &v]).await;
    assert_eq!(o.status.code(), Some(0), "{}\n{}", out(&o), err(&o));
    assert!(out(&o).lines().any(|l| l == line), "{}", out(&o));
    let o = ham(&h, &["pull", &v, "--json"]).await;
    let pulled: Value = serde_json::from_str(out(&o).trim()).unwrap();
    assert_eq!(pulled["review"], named, "{pulled}");
    let o = ham(&h, &["pull", &v, "--artifact", "findings", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}\n{}", out(&o), err(&o));
    let record: Value = serde_json::from_str(out(&o).trim()).unwrap();
    assert_eq!(record["baseSha"], BASE, "{record}");
    assert_eq!(record["proposedHeadSha"], MERGE, "{record}");
    assert_eq!(record["startedOnSha"], MERGE, "{record}");
    let o = ham(&h, &["pull", &v, "--artifact", "findings"]).await;
    let want = format!(
        "review run {v} started on {MERGE}, a later commit than run {run} delivered; the review is bound to git diff {BASE} {MERGE}"
    );
    assert_eq!(out(&o).lines().next(), Some(want.as_str()));
    // The line of a followed run, once. The stand-in writes the events of the run's end, so the follow ends.
    fake.mem.complete_run(&v, false);
    let o = ham(&h, &["watch", &v]).await;
    assert_eq!(
        out(&o).lines().filter(|l| *l == line).count(),
        1,
        "{}",
        out(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1503_a_run_without_a_repository_is_refused_before_anything_is_sent() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1503-zip");
    let run = delivered(&fake, json!({"mode": "s3-only"})).await;
    let before = posts(&fake).len();
    let o = review(&h, &run, &["--head", MERGE]).await;
    assert_eq!(o.status.code(), Some(1), "{}\n{}", out(&o), err(&o));
    let said = err(&o);
    for words in [&run, "zip alone", "no repository", "nothing was started"] {
        assert!(said.contains(words), "{words}: {said}");
    }
    assert_eq!(posts(&fake).len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1503_the_stages_refusal_names_both_commits_and_starts_nothing() {
    for (tip, needs, words) in [
        (MERGE, vec![BASE], "ancestor"),
        (OTHER, vec![HEAD], "the newest commit of"),
    ] {
        let fake = Fake::start().await;
        let h = home(&fake, "i1503-refused");
        let run = delivered(&fake, on_repo()).await;
        branch_holds(&fake, &run, tip, &needs);
        let runs = fake.mem.run_ids().len();
        let o = review(&h, &run, &["--head", MERGE]).await;
        assert_eq!(o.status.code(), Some(1), "{}\n{}", out(&o), err(&o));
        let said = err(&o);
        for words in [MERGE, HEAD, words] {
            assert!(said.contains(words), "{words}: {said}");
        }
        assert_eq!(fake.mem.run_ids().len(), runs, "no run was created");
    }
}

/// The delivered head itself is what a review reads without the option: the same start, and no gateway.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1503_the_delivered_head_named_on_the_line_is_the_start_without_the_option() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1503-same");
    let run = delivered(&fake, on_repo()).await;
    let o = review(&h, &run, &["--head", HEAD]).await;
    assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
    let o = review(&h, &run, &[]).await;
    assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
    let sent = posts(&fake);
    assert_eq!(sent[sent.len() - 1], sent[sent.len() - 2]);
}

/// A stage before this release refuses the members together (its answer, word for word), or does not know `requiredBaseSha` at all.
struct OlderStage(Value);

impl ham::http::ControlPlane for OlderStage {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<ham::http::Response, ham::http::TransportError> {
        Ok(ham::http::Response {
            status: 400,
            headers: Default::default(),
            body: self.0.to_string().into_bytes(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<ham::http::Response, ham::http::TransportError> {
        Err(ham::http::TransportError::Refused("not used".into()))
    }
}

#[tokio::test]
async fn i1503_an_older_stage_is_named_with_the_option_and_the_update() {
    let run = "01K6A0000000000000000000S7";
    let req = serde_json::from_value(json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": MODEL, "rules": [],
        "baseRef": format!("harness/{run}"), "requiredBaseSha": MERGE, "continueFrom": {"runId": run, "headSha": HEAD}}))
    .unwrap();
    for answer in [
        json!({"code": "invalid-base", "message": "requiredBaseSha does not go with continueFrom: a follow-up starts from the head the earlier run delivered"}),
        json!({"code": "bad-request", "message": "StartDirectRunRequest: unknown field `requiredBaseSha`"}),
    ] {
        let api = ham::api::Api::new(std::sync::Arc::new(OlderStage(answer)));
        let e = api.start_direct_run(&req, "k").await.unwrap_err();
        assert!(
            matches!(&e, ham::api::ApiError::Http { status: 400, error } if error.code == "stage-predates-review-head"),
            "{e:?}"
        );
        let said = e.to_string();
        assert!(
            said.contains("--head") && said.contains("ham update"),
            "{said}"
        );
        assert!(!said.contains("requiredBaseSha"), "{said}");
    }
}

/// The branch and the commit count when the files of `--attach` are placed: a file that fits only without them is uploaded, as any file that
/// does not fit in the request is, and the start is not refused for its size.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1503_a_file_that_fits_only_without_the_commit_is_uploaded() {
    use harness_protocol::direct::{MAX_REQUEST_BYTES, event_body_bytes};
    let fake = Fake::start().await;
    let h = home(&fake, "i1503-size");
    let run = delivered(&fake, on_repo()).await;
    branch_holds(&fake, &run, MERGE, &[HEAD, BASE]);
    let file = h.root.join("notes.txt");
    let path = file.to_str().unwrap().to_string();
    std::fs::write(&file, "a").unwrap();
    let args = ["--head", MERGE, "--attach", &path];
    let o = review(&h, &run, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
    let small = posts(&fake).pop().unwrap();
    let v: Value = serde_json::from_slice(&small).unwrap();
    assert!(
        v.get("uploads").is_none(),
        "the small file rides in the request"
    );
    // With this file the whole request is 40 bytes over the limit, and within it without the branch and the commit.
    let room = MAX_REQUEST_BYTES - event_body_bytes(&small);
    std::fs::write(&file, "a".repeat(1 + room + 40)).unwrap();
    let before = posts(&fake).len();
    let o = review(&h, &run, &args).await;
    let sent = posts(&fake);
    assert!(sent.len() > before, "no start was sent: {}", err(&o));
    let v: Value = serde_json::from_slice(&sent[before]).unwrap();
    assert_eq!(v["uploads"][0]["name"], "notes.txt", "{}", v["uploads"]);
    assert_eq!(v["requiredBaseSha"], MERGE);
    assert!(v.get("attachments").is_none());
}

/// The line `ham` prints after a start whose answers all said "later" names a value; the same line with it is the same start for the stage, so
/// it finds the bundle and the run of the tries before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1503_the_same_line_sent_again_is_the_same_start() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1503-again");
    let run = delivered(&fake, on_repo()).await;
    branch_holds(&fake, &run, MERGE, &[HEAD, BASE]);
    let args = [
        "continue", &run, "--review", "--head", MERGE, "--model", MODEL,
    ];
    let args = [&args[..], &["--no-rules", "--no-follow", "--json"]].concat();
    let mut started = Vec::new();
    for _ in 0..2 {
        let o = ham_with(&h, &args, &[("HAMH_IDEMPOTENCY_NONCE", "n-1503")]).await;
        let v: Value = serde_json::from_str(out(&o).lines().next().unwrap()).unwrap();
        started.push(v["runId"].as_str().unwrap().to_string());
    }
    assert_eq!(started[0], started[1]);
}
