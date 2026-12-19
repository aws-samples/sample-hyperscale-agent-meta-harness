//! Protocol 1.90.0 (issue 1393): the repo-gateway's operation `stage-message-branch`, which control-api
//! invokes asynchronously for a message that brings in a branch, and which runs off the request path within the gateway's own 900 s. It
//! fetches the branch, bundles it with `^<baseSha>` when that commit is present after the fetch (the history the session's clone holds is
//! left out; with no base, or a base the repository does not hold, the whole history), verifies it and writes it at the message's key. A
//! stage that fails writes the failure text at that key instead (`stage_failure_text`), so agentd delivers the message's text with the
//! error. A key that holds an object already is not staged again: one stage per message id. The CodeCommit fake's repositories are bare
//! repositories, so git runs for real.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::gateway::{Gateway, GatewayRequest};
use delivery::git::Git;
use harness_protocol::messages::stage_object_of;
use serde_json::{Value, json};
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z
const MESSAGE: &str = "01M5A2R7K3C9XJ4D8E6F000001";

struct World {
    _tmp: tempfile::TempDir,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
    base: String,
    feature: String,
}

/// A repository whose `main` holds 40 commits and whose `feature` adds one commit on top of them.
fn world() -> World {
    world_with(None)
}

/// [`world`], with the git program the gateway runs: `Some(script)` is a wrapper that the test writes.
fn world_with(wrapper: Option<&str>) -> World {
    let tmp = tmp();
    let root: PathBuf = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new(
            match wrapper {
                Some(body) => {
                    use std::os::unix::fs::PermissionsExt;
                    let path = root.join("git-wrapper.sh");
                    std::fs::write(&path, body).unwrap();
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                    path
                }
                None => PathBuf::from("git"),
            },
            &home,
        ),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || AT,
        repo_names: Default::default(),
        // Issue 1413: the throttle wait of a push-pr step; this test makes none.
        throttle: Default::default(),
    };
    let (work, _) = work_repo(&root, "target-work", &[&[("app.py", "print('app')\n")]]);
    for i in 0..40 {
        let body = format!("x = {i}\n");
        commit(
            &work,
            &[("history.py", Some(&body))],
            &format!("history {i}"),
        );
    }
    let base = git(&work, &["rev-parse", "main"]);
    git(&work, &["checkout", "-q", "-b", "feature"]);
    let feature = commit(
        &work,
        &[("login.py", Some("def login(): pass\n"))],
        "add login",
    );
    git(&work, &["checkout", "-q", "main"]);
    publish(&work, &remotes_dir, FIXTURE);
    World {
        _tmp: tmp,
        gw,
        base,
        feature,
    }
}

fn req(branch: &str, base: Option<&str>) -> GatewayRequest {
    let mut v = json!({
        "operation": "stage-message-branch", "runId": RUN, "messageId": MESSAGE,
        "target": format!("cc:{FIXTURE}"), "branch": branch
    });
    if let Some(b) = base {
        v["baseSha"] = json!(b);
    }
    serde_json::from_value(v).unwrap()
}

fn key() -> String {
    format!("runs/{RUN}/input/fetch/m-{MESSAGE}.bundle")
}

/// The prerequisites a bundle names in its header (the `-<sha>` lines): the commits a clone must hold to take it. A bundle with `^<base>`
/// names the base; a bundle of the whole history names none.
fn prerequisites(bytes: &[u8]) -> Vec<String> {
    let end = bytes.windows(2).position(|w| w == b"\n\n").unwrap();
    String::from_utf8_lossy(&bytes[..end])
        .lines()
        .filter_map(|l| l.strip_prefix('-'))
        .map(|l| l.split(' ').next().unwrap().to_string())
        .collect()
}

/// The tip a bundle names at the message's ref.
fn tip_of(bytes: &[u8]) -> String {
    let end = bytes.windows(2).position(|w| w == b"\n\n").unwrap();
    let at = format!("refs/hamh/fetch/m-{MESSAGE}");
    String::from_utf8_lossy(&bytes[..end])
        .lines()
        .find_map(|l| l.strip_suffix(&format!(" {at}")).map(str::to_string))
        .unwrap()
}

#[tokio::test]
async fn int_p190_566fix_the_stage_leaves_out_the_base_the_clone_holds_and_writes_the_bundle_at_the_key()
 {
    let w = world();
    let v: Value = w.gw.handle(req("feature", Some(&w.base))).await.unwrap();
    assert_eq!(v["key"], json!(key()), "{v}");
    assert_eq!(v["sha"], json!(w.feature), "{v}");
    let bytes = w.gw.blobs.get(&key()).unwrap();
    assert_eq!(stage_object_of(&bytes), Ok(()));
    assert_eq!(
        prerequisites(&bytes),
        vec![w.base.clone()],
        "the base is left out"
    );
    assert_eq!(tip_of(&bytes), w.feature);
    // The same message without a base: the whole history, which is larger.
    let w2 = world();
    w2.gw.handle(req("feature", None)).await.unwrap();
    let whole = w2.gw.blobs.get(&key()).unwrap();
    assert!(prerequisites(&whole).is_empty());
    assert!(
        whole.len() > bytes.len(),
        "{} > {}",
        whole.len(),
        bytes.len()
    );
}

#[tokio::test]
async fn int_p190_566fix_a_base_the_repository_does_not_hold_bundles_the_whole_history() {
    let w = world();
    w.gw.handle(req("feature", Some(&"ab".repeat(20))))
        .await
        .unwrap();
    let bytes = w.gw.blobs.get(&key()).unwrap();
    assert!(prerequisites(&bytes).is_empty());
    assert_eq!(tip_of(&bytes), w.feature);
}

#[tokio::test]
async fn int_p190_566fix_a_branch_the_base_already_reaches_is_bundled_with_its_tip_alone() {
    let w = world();
    w.gw.handle(req("main", Some(&w.base))).await.unwrap();
    let bytes = w.gw.blobs.get(&key()).unwrap();
    assert_eq!(tip_of(&bytes), w.base);
    assert_eq!(
        prerequisites(&bytes).len(),
        1,
        "the tip's parent is left out"
    );
}

#[tokio::test]
async fn int_p190_566fix_a_stage_that_fails_writes_the_failure_text_at_the_key() {
    let w = world();
    // The branch went between control-api's read of its ref and the stage.
    let v: Value = w.gw.handle(req("gone", Some(&w.base))).await.unwrap();
    assert_eq!(v["failed"], json!(true), "{v}");
    let bytes = w.gw.blobs.get(&key()).unwrap();
    let why = stage_object_of(&bytes).unwrap_err();
    assert!(why.contains("gone does not exist"), "{why}");
    assert_eq!(w.gw.blobs.keys(), vec![key()], "only the mark is written");
}

/// Lambda may deliver an asynchronous invocation more than once. A second stage of the same message writes the same key again with a
/// bundle of the same branch at the same ref, so the session fetches one branch once whichever write it reads (control-api asks once per
/// new message id; the ledger hands the message out once).
#[tokio::test]
async fn int_p190_566fix_a_second_stage_of_the_same_message_writes_the_same_bundle_at_the_same_key()
{
    let w = world();
    w.gw.handle(req("feature", Some(&w.base))).await.unwrap();
    let first = w.gw.blobs.get(&key()).unwrap();
    w.gw.handle(req("feature", Some(&w.base))).await.unwrap();
    assert_eq!(w.gw.blobs.keys(), vec![key()], "one key per message");
    let second = w.gw.blobs.get(&key()).unwrap();
    assert_eq!(tip_of(&second), tip_of(&first));
    assert_eq!(prerequisites(&second), prerequisites(&first));
}

/// The ids of a stage are checked before anything is read: a run id that names no harness branch and a message id that is no ULID are the
/// invocation's error and write nothing; an upper-case or short base is no commit id and is not asked for (the whole history is bundled).
#[tokio::test]
async fn int_p190_566fix_bad_ids_write_nothing_and_a_malformed_base_is_not_used() {
    let w = world();
    let bad_run: GatewayRequest = serde_json::from_value(json!({
        "operation": "stage-message-branch", "runId": "not a run", "messageId": MESSAGE,
        "target": format!("cc:{FIXTURE}"), "branch": "feature"
    }))
    .unwrap();
    assert!(w.gw.handle(bad_run).await.is_err());
    let bad_message: GatewayRequest = serde_json::from_value(json!({
        "operation": "stage-message-branch", "runId": RUN, "messageId": "m-1",
        "target": format!("cc:{FIXTURE}"), "branch": "feature"
    }))
    .unwrap();
    match w.gw.handle(bad_message).await {
        Err(delivery::error::DeliveryError::Invalid(m)) => assert!(m.contains("ULID"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
    for base in [w.base.to_uppercase(), w.base[..12].to_string()] {
        let w = world();
        w.gw.handle(req("feature", Some(&base))).await.unwrap();
        let bytes = w.gw.blobs.get(&key()).unwrap();
        assert!(prerequisites(&bytes).is_empty(), "{base}");
    }
}

/// A target the stage does not serve (a repository no allowlist entry names) fails the stage: the failure text names the refusal.
#[tokio::test]
async fn int_p190_566fix_a_refused_target_writes_the_refusal_as_the_failure_text() {
    let w = world();
    let other: GatewayRequest = serde_json::from_value(json!({
        "operation": "stage-message-branch", "runId": RUN, "messageId": MESSAGE,
        "target": "cc:hamh-e2e-not-allowed", "branch": "feature"
    }))
    .unwrap();
    let v: Value = w.gw.handle(other).await.unwrap();
    assert_eq!(v["failed"], json!(true), "{v}");
    let why = stage_object_of(&w.gw.blobs.get(&key()).unwrap()).unwrap_err();
    assert!(why.contains("hamh-e2e-not-allowed"), "{why}");
}

/// The synchronous `fetch-branch` of a stage that stages at once checks the same ids and names a branch the repository lost meanwhile.
#[tokio::test]
async fn int_p190_566fix_fetch_branch_checks_its_ids_and_its_branch_name() {
    let w = world();
    let bad: GatewayRequest = serde_json::from_value(json!({
        "operation": "fetch-branch", "runId": RUN, "messageId": "m-1",
        "target": format!("cc:{FIXTURE}"), "branch": "feature"
    }))
    .unwrap();
    assert!(w.gw.handle(bad).await.is_err());
    let name: GatewayRequest = serde_json::from_value(json!({
        "operation": "fetch-branch", "runId": RUN, "messageId": MESSAGE,
        "target": format!("cc:{FIXTURE}"), "branch": "a..b"
    }))
    .unwrap();
    match w.gw.handle(name).await {
        Err(delivery::error::DeliveryError::Invalid(m)) => {
            assert!(m.contains("is not a branch name"), "{m}")
        }
        other => panic!("{other:?}"),
    }
    // base-exists refuses a ref that is no branch name before any read, and answers the stage's sentence for a missing one.
    let bad_ref: GatewayRequest = serde_json::from_value(json!({
        "operation": "base-exists", "target": format!("cc:{FIXTURE}"), "baseRef": "refs/tags/v1"
    }))
    .unwrap();
    assert!(w.gw.handle(bad_ref).await.is_err());
    let missing: GatewayRequest = serde_json::from_value(json!({
        "operation": "base-exists", "target": format!("cc:{FIXTURE}"), "baseRef": "gone"
    }))
    .unwrap();
    let v = w.gw.handle(missing).await.unwrap();
    assert_eq!(v["exists"], json!(false), "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("does not exist"),
        "{v}"
    );
    assert!(w.gw.blobs.keys().is_empty());
}

/// Issue 1393: the bundle leaves out the base when the branch fetch has brought the base in, whether or not
/// the remote takes a want for a commit it does not advertise. The remote refuses such a want (`uploadpack.allowAnySHA1InWant=false`) and the
/// client speaks protocol v0, which is how git refuses it; the fetch of the base by id fails, and the base is there all the same.
#[tokio::test]
async fn int_p190_566fixfix_a_remote_that_refuses_unadvertised_wants_still_gets_the_bundle_without_the_base()
 {
    let w = world_with(Some("#!/bin/sh\nexec git -c protocol.version=0 \"$@\"\n"));
    let remote = w
        ._tmp
        .path()
        .join("codecommit")
        .join(format!("{FIXTURE}.git"));
    git(
        &remote,
        &["config", "uploadpack.allowAnySHA1InWant", "false"],
    );
    // The base is a commit the run's session holds that is no branch tip of the repository: the remote does not advertise it.
    let base = git(&remote, &["rev-parse", &format!("{}~3", w.base)]);
    // The remote really refuses the want of the base by id, as the test means it to.
    let probe = w._tmp.path().join("probe.git");
    git(
        w._tmp.path(),
        &["init", "-q", "--bare", probe.to_str().unwrap()],
    );
    let refused = std::process::Command::new("git")
        .current_dir(&probe)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "protocol.version=0",
            "fetch",
            "-q",
            remote.to_str().unwrap(),
            &base,
        ])
        .output()
        .unwrap();
    assert!(!refused.status.success(), "the remote takes a want by id");
    let v: Value = w.gw.handle(req("feature", Some(&base))).await.unwrap();
    assert_eq!(v["sha"], json!(w.feature), "{v}");
    let bytes = w.gw.blobs.get(&key()).unwrap();
    assert_eq!(
        prerequisites(&bytes),
        vec![base.clone()],
        "the bundle still leaves out the base the branch fetch brought in"
    );
    assert_eq!(tip_of(&bytes), w.feature);
}

/// Issue 1393: the gateway asks the repository for the base by id only when the branch fetch left it absent. A git that
/// refuses every fetch of the base by id (what a server that takes no want for an unadvertised commit does, whatever its client) makes the
/// gateway's old order bundle the whole history; asking `rev-parse` first never makes the fetch, and the call log shows none.
#[tokio::test]
async fn int_p190_566fixfix_the_base_is_fetched_by_id_only_when_the_branch_fetch_left_it_absent() {
    // The history is deterministic (fixed dates), so the base of a first world names the base of the second.
    let base = world().base;
    let tmp_log = tmp();
    let log = tmp_log.path().join("git-calls.log");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {log}\nfor a in \"$@\"; do last=\"$a\"; case \"$a\" in fetch) f=1;; esac; done\nif [ -n \"$f\" ] && [ \"$last\" = \"{base}\" ]; then echo 'error: Server does not allow request for unadvertised object' >&2; exit 128; fi\nexec git \"$@\"\n",
        log = log.display()
    );
    let w = world_with(Some(&script));
    assert_eq!(w.base, base);
    let v: Value = w.gw.handle(req("feature", Some(&w.base))).await.unwrap();
    assert_eq!(v["sha"], json!(w.feature), "{v}");
    let bytes = w.gw.blobs.get(&key()).unwrap();
    assert_eq!(
        prerequisites(&bytes),
        vec![w.base.clone()],
        "the base is left out: the branch fetch brought it in"
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(
        !calls
            .lines()
            .any(|l| l.split_whitespace().any(|w| w == "fetch") && l.ends_with(&w.base)),
        "the base was fetched by id although it was present:\n{calls}"
    );
}

/// Issue 1393: a transient failure (git cannot reach the repository) is the invocation's error, so Lambda tries again, and it
/// writes no failure text; the failure text stays for a refusal and for input that is invalid. The last try is covered by the on-failure
/// destination (control-api), which writes the text.
#[tokio::test]
async fn int_p190_566fixfix_a_transient_failure_is_the_invocations_error_and_writes_nothing() {
    let script = "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = fetch ]; then echo 'fatal: unable to access the repository: Could not resolve host' >&2; exit 128; fi; done\nexec git \"$@\"\n";
    let w = world_with(Some(script));
    let got = w.gw.handle(req("feature", Some(&w.base))).await;
    assert!(
        matches!(&got, Err(delivery::error::DeliveryError::Unavailable(m)) if m.contains("Could not resolve host")),
        "{got:?}"
    );
    assert!(
        w.gw.blobs.keys().is_empty(),
        "no failure text is written for a try that Lambda repeats: {:?}",
        w.gw.blobs.keys()
    );
}
