//! Issue 1361: `ham-admin runs list [--tag <tag>] [--json]` and `ham-admin runs show <runId>` end to end against the local `/v1` API over
//! the real control-api handler: an operator lists the runs of every owner of the stage, newest first, each with its owner, and reads one
//! by id; a caller outside the operator pattern exits 1 with the API's reason; a usage error exits 2 before any call.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use serde_json::Value;
use std::path::PathBuf;
use std::process::Output;
use support::{AKID, AKID_VERIFIER, Fake, ME, SECRET, TOKEN};

/// A config naming the fake and a `credential_process` profile that hands out the access key `akid`.
fn home(fake: &Fake, label: &str, akid: &str) -> support::Scratch {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join("config/ham")).unwrap();
    std::fs::write(
        root.join("config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint,
            support::REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{akid}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            script.display(),
            support::REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    root
}

async fn admin(root: &PathBuf, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham-admin"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", std::env::temp_dir())
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn both(o: &Output) -> String {
    format!("{}{}", text(&o.stdout), text(&o.stderr))
}

/// The stage: runs of the operator (`ME`) and of the verifier, planted in an order that is not their order in time, so a list that is not
/// sorted by creation time shows it. Returns the ids, oldest first: verifier, operator, verifier (untagged), verifier, operator.
fn stage(fake: &Fake) -> Vec<String> {
    let m = &fake.mem;
    let verifier = support::verifier();
    let b = m.plant_run(
        &verifier,
        "2026-12-10T09:30:00Z",
        &["project:demo"],
        "verifier run b",
    );
    let a = m.plant_run(
        &verifier,
        "2026-12-10T09:10:00Z",
        &["project:demo", "nightly"],
        "verifier run a",
    );
    let e = m.plant_run(
        ME,
        "2026-12-10T09:50:00Z",
        &["project:demo"],
        "operator run e",
    );
    let c = m.plant_run(&verifier, "2026-12-10T09:25:00Z", &[], "verifier run c");
    let d = m.plant_run(
        ME,
        "2026-12-10T09:20:00Z",
        &["project:demo-two"],
        "operator run d",
    );
    vec![a, d, c, b, e]
}

/// The run ids of `--json` output, in its order, and the owner of each.
fn json_rows(o: &Output) -> Vec<(String, String)> {
    let v: Value =
        serde_json::from_str(&text(&o.stdout)).unwrap_or_else(|e| panic!("{e}: {}", both(o)));
    v["runs"]
        .as_array()
        .unwrap_or_else(|| panic!("no runs list: {v}"))
        .iter()
        .map(|r| {
            (
                r["runId"].as_str().unwrap().to_string(),
                r["ownerPrincipalArn"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1361_runs_list_with_a_tag_lists_the_tagged_runs_of_every_owner_newest_first() {
    let verifier = support::verifier();
    let fake = Fake::start().await;
    // Pages of two runs, so the command must follow the page token to see every run.
    fake.mem
        .runs_page
        .store(2, std::sync::atomic::Ordering::SeqCst);
    let [a, d, c, b, e]: [String; 5] = stage(&fake).try_into().unwrap();
    let h = home(&fake, "admin-runs-list", AKID);

    let o = admin(&h, &["runs", "list", "--tag", "project:demo", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "TRIGGER PRESENT: {}", both(&o));
    assert_eq!(
        json_rows(&o),
        vec![
            (e.clone(), ME.to_string()),
            (b.clone(), verifier.clone()),
            (a.clone(), verifier.clone()),
        ],
        "the runs whose start tags hold project:demo exactly, newest first"
    );
    let pages = fake
        .mem
        .seen()
        .iter()
        .filter(|s| s.method == "GET" && s.path == "/v1/admin/runs")
        .count();
    assert!(
        pages >= 3,
        "five runs in pages of two: {pages} page(s) read"
    );

    // Without a filter: every run of the stage, one line each with its id, status, creation time, owner and tags.
    let o = admin(&h, &["runs", "list"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", both(&o));
    let lines: Vec<String> = text(&o.stdout).lines().map(str::to_string).collect();
    assert_eq!(
        lines,
        vec![
            format!("{e}  complete  2026-12-10T09:50:00Z  {ME}  project:demo"),
            format!("{b}  complete  2026-12-10T09:30:00Z  {verifier}  project:demo"),
            format!("{c}  complete  2026-12-10T09:25:00Z  {verifier}"),
            format!("{d}  complete  2026-12-10T09:20:00Z  {ME}  project:demo-two"),
            format!("{a}  complete  2026-12-10T09:10:00Z  {verifier}  project:demo nightly"),
        ]
    );
    // The text form takes the filter too; a tag no run carries lists nothing and is no error.
    let o = admin(&h, &["runs", "list", "--tag", "nightly"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", both(&o));
    assert_eq!(
        text(&o.stdout),
        format!("{a}  complete  2026-12-10T09:10:00Z  {verifier}  project:demo nightly\n")
    );
    let o = admin(&h, &["runs", "list", "--json", "--tag", "project"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", both(&o));
    assert_eq!(json_rows(&o), Vec::<(String, String)>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1361_runs_show_prints_the_detail_of_another_owners_run() {
    let verifier = support::verifier();
    let fake = Fake::start().await;
    let ids = stage(&fake);
    let h = home(&fake, "admin-runs-show", AKID);
    let o = admin(&h, &["runs", "show", &ids[0]]).await;
    assert_eq!(o.status.code(), Some(0), "TRIGGER PRESENT: {}", both(&o));
    let v: Value =
        serde_json::from_str(&text(&o.stdout)).unwrap_or_else(|e| panic!("{e}: {}", both(&o)));
    assert_eq!(v["summary"]["runId"], ids[0].as_str(), "{v}");
    assert_eq!(v["summary"]["ownerPrincipalArn"], verifier.as_str(), "{v}");
    assert_eq!(v["objective"], "verifier run a", "{v}");
    assert_eq!(
        v["summary"]["startTags"],
        serde_json::json!(["project:demo", "nightly"]),
        "{v}"
    );
    // The maintainers' own route stays the maintainers': the operator's `ham` still cannot read the run there.
    let gets: Vec<String> = fake
        .mem
        .seen()
        .iter()
        .filter(|s| s.path.starts_with("/v1/"))
        .map(|s| format!("{} {}", s.method, s.path))
        .collect();
    assert_eq!(gets, vec![format!("GET /v1/admin/runs/{}", ids[0])]);
    // An id of no run is the API's 404, exit 1.
    let o = admin(&h, &["runs", "show", "01M9NQ263GZ7QFF6V3CZ8NCE5X"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", both(&o));
    assert_eq!(
        text(&o.stderr).trim_end(),
        "ham-admin: no run 01M9NQ263GZ7QFF6V3CZ8NCE5X"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1361_a_caller_outside_the_operator_pattern_exits_1_with_the_reason() {
    let verifier = support::verifier();
    let fake = Fake::start().await;
    let ids = stage(&fake);
    let h = home(&fake, "admin-runs-refused", AKID_VERIFIER);
    let pattern = format!("{}/*", ME.rsplit_once('/').unwrap().0);
    let reason = format!(
        "ham-admin: ham-admin runs needs an operator principal ({pattern}); the caller is {verifier}"
    );
    for args in [
        vec!["runs", "list"],
        vec!["runs", "list", "--tag", "project:demo", "--json"],
        vec!["runs", "show", ids[1].as_str()],
    ] {
        let o = admin(&h, &args).await;
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", both(&o));
        assert_eq!(text(&o.stderr).trim_end(), reason, "{args:?}");
        assert_eq!(text(&o.stdout), "", "{args:?}");
    }
    let seen = fake.mem.seen();
    assert!(
        seen.iter().any(|s| s.path == "/v1/admin/runs"),
        "TRIGGER PRESENT: the call was made"
    );
    assert!(
        seen.iter()
            .all(|s| s.caller.as_deref() == Some(verifier.as_str())),
        "{seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1361_runs_with_a_bad_argument_exits_2_before_any_call() {
    let fake = Fake::start().await;
    let h = home(&fake, "admin-runs-usage", AKID);
    let runs_usage = "ham-admin runs list [--tag <tag>] [--json] | runs show <runId>";
    for args in [
        vec!["runs"],
        vec!["runs", "lst"],
        vec!["runs", "list", "--tag"],
        vec!["runs", "list", "--tag", ""],
        vec!["runs", "list", "--tag", "a", "--tag", "b"],
        vec!["runs", "list", "--json", "--json"],
        vec!["runs", "list", "--owner", "x"],
        vec!["runs", "show"],
        vec!["runs", "show", "01M9NQ263GZ7QFF6V3CZ8NCE5X", "--json"],
    ] {
        let o = admin(&h, &args).await;
        assert_eq!(
            o.status.code(),
            Some(2),
            "TRIGGER PRESENT: {args:?}: {}",
            both(&o)
        );
        assert!(
            text(&o.stderr).contains(runs_usage),
            "{args:?}: {}",
            text(&o.stderr)
        );
        assert_eq!(text(&o.stdout), "", "{args:?}");
    }
    assert!(
        fake.mem.seen().iter().all(|s| !s.path.contains("/admin/")),
        "no call was made"
    );
}
