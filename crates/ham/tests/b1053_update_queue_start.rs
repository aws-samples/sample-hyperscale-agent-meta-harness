//! A start sent while the stage is being updated asks to wait in the stage's queue (the query word `duringUpdate=wait` of
//! `POST /v1/direct/runs`), unless `run.wait_for_stage_update` is off. The start line, the JSON start line and the TUI say that the run
//! waits for the update; the run list names the wait while the run is held. With the switch off the start is the start of before, and a
//! stage that is being updated refuses it with its one sentence.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, stage_updating};
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham::tui::{App, DirectSettings, Msg};
use ham_core::command::{Command, parse};
use ham_core::config::{parse_config, wait_for_stage_update};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::{RunSummary, StartDirectRunRequest, StartRunResponse};
use harness_protocol::goal::GoalStatus;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const RUN: &str = "01K6A0000000000000000000S7";

/// A stage that is being updated: it queues a start that asks for it and refuses every other one.
struct Updating {
    paths: Mutex<Vec<String>>,
}

impl ControlPlane for Updating {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.paths.lock().unwrap().push(path.to_string());
        let (status, answer) = if method == "POST" && path.ends_with("?duringUpdate=wait") {
            (
                201,
                json!({"runId": RUN, "status": "active", "waitsForUpdate": true}),
            )
        } else {
            (
                409,
                json!({"code": "stage-updating", "message": "This stage is being updated, so it starts no new runs. Try again in a few minutes."}),
            )
        };
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: answer.to_string().into_bytes(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

fn updating() -> Arc<Updating> {
    Arc::new(Updating {
        paths: Mutex::new(Vec::new()),
    })
}

fn request() -> StartDirectRunRequest {
    let Command::StartDirect(args) = parse(&["Repair the parser", "--s3-only", "--direct"])
        .unwrap()
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false)
        .unwrap()
        .request(DirectInputs::default())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1053_a_start_asks_the_stage_to_queue_it_during_an_update() {
    let stage = updating();
    let started = start_direct(&Api::new(stage.clone()), &request(), "n1")
        .await
        .unwrap();
    assert_eq!(started.run_id, RUN);
    assert_eq!(started.status, GoalStatus::Active);
    assert!(started.waits_for_update);
    assert_eq!(
        stage.paths.lock().unwrap().as_slice(),
        ["/v1/direct/runs?duringUpdate=wait"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1053_the_off_switch_sends_the_start_of_before_and_gets_the_refusal() {
    let stage = updating();
    let off = parse_config("configVersion = 1\n[run]\nwait_for_stage_update = false\n").unwrap();
    let api = Api::new(stage.clone()).waiting_during_update(wait_for_stage_update(&off));
    let e = start_direct(&api, &request(), "n1").await.unwrap_err();
    assert!(stage_updating(&e), "{e}");
    assert_eq!(stage.paths.lock().unwrap().as_slice(), ["/v1/direct/runs"]);
}

fn summary(status: &str, since: Option<&str>) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": status, "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-05T16:00:00Z", "ownerPrincipalArn": "arn:aws:iam::123456789012:user/me"
    });
    if let Some(s) = since {
        v["updateWaitSince"] = json!(s);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn b1053_the_run_list_names_the_wait_for_the_update() {
    let line = ham::cli::runs_line(&summary("active", Some("2026-12-05T16:01:00Z")));
    assert!(
        line.contains("waits for the stage's update (since 2026-12-05T16:01:00Z)"),
        "{line}"
    );
    let line = ham::cli::runs_line(&summary("cleared", Some("2026-12-05T16:01:00Z")));
    assert!(
        line.contains("did not start (waited for the stage's update)"),
        "{line}"
    );
    let line = ham::cli::runs_line(&summary("active", None));
    assert!(!line.contains("update"), "{line}");
}

fn screen_text(app: &App) -> String {
    let mut t = Terminal::new(TestBackend::new(160, 50)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..50 {
        for x in 0..160 {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn started_app(waits: bool) -> String {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        },
    );
    app.update(Msg::Started(Ok(StartRunResponse {
        run_id: RUN.into(),
        status: GoalStatus::Active,
        upload: None,
        waits_for_update: waits,
    })));
    screen_text(&app)
}

#[test]
fn b1053_the_tui_says_that_a_started_run_waits_for_the_update() {
    let text = started_app(true);
    assert!(
        text.contains("the run waits in the stage's queue"),
        "{text}"
    );
    let text = started_app(false);
    assert!(
        !text.contains("the run waits in the stage's queue"),
        "{text}"
    );
}

/// A stage whose run list is `runs`, one page.
struct Listing {
    runs: serde_json::Value,
}

impl ControlPlane for Listing {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        Ok(Response {
            status: 200,
            headers: BTreeMap::new(),
            body: json!({"runs": self.runs}).to_string().into_bytes(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// Made-up ids: a run that works, a run held for a time and a run queued for the stage's update.
const WORKS: &str = "01K6A0000000000000000000S1";
const AT_A_TIME: &str = "01K6A0000000000000000000S2";
const QUEUED: &str = "01K6A0000000000000000000S3";

fn listed(id: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut v = json!({
        "runId": id, "status": "active", "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-05T16:00:00Z", "ownerPrincipalArn": "arn:aws:iam::123456789012:user/me"
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

async fn drained(runs: serde_json::Value) -> ham::update::DrainEnd {
    let opts = ham::update::DrainOptions {
        poll: std::time::Duration::from_millis(1),
        limit: std::time::Duration::from_secs(60),
        no_wait: true,
    };
    ham::update::drain(
        &Api::new(Arc::new(Listing { runs })),
        &opts,
        &ham::output::Output::capture(),
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1053_ham_update_waits_for_the_runs_that_work_and_not_for_runs_that_wait_to_start() {
    let at = json!({"startWhen": {"at": "2027-01-05T09:00:00Z"}});
    let queued = json!({"updateWaitSince": "2026-12-05T16:01:00Z"});
    let end = drained(json!([
        listed(WORKS, json!({})),
        listed(AT_A_TIME, at.clone()),
        listed(QUEUED, queued.clone())
    ]))
    .await;
    assert_eq!(
        end,
        ham::update::DrainEnd::NotWaiting(vec![WORKS.to_string()])
    );
    let end = drained(json!([listed(AT_A_TIME, at), listed(QUEUED, queued)])).await;
    assert_eq!(end, ham::update::DrainEnd::Clear);
}

/// The composer's start (the real `tui::submit_direct_with_env`, which the terminal app calls for a start from the message box) hands the
/// stage's answer to the screen whole: a stage that queued the start says `waitsForUpdate`, and without it the screen never shows the notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1053_the_composers_start_hands_the_wait_for_the_update_to_the_screen() {
    let root = support::scratch("b1053-composer");
    std::fs::create_dir_all(root.join("config/ham")).unwrap();
    std::fs::write(
        root.join("config/ham/config.toml"),
        "configVersion = 1\n\n[run]\nrules = false\n",
    )
    .unwrap();
    let (config, home) = (
        root.join("config").display().to_string(),
        root.display().to_string(),
    );
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(home.clone()),
        _ => None,
    };
    let words = [
        "--prompt",
        "Repair the parser",
        "--s3-only",
        "--no-rules",
        "--direct",
        "--model",
        support::MODEL,
    ];
    let Command::StartDirect(args) = parse(&words).unwrap().command else {
        panic!("not a start");
    };
    let stage = updating();
    let r = ham::tui::submit_direct_with_env(&Api::new(stage.clone()), &args, "b1053-nonce", &env)
        .await
        .unwrap();
    let paths = stage.paths.lock().unwrap().clone();
    assert!(
        paths.contains(&"/v1/direct/runs?duringUpdate=wait".to_string()),
        "{paths:?}"
    );
    assert_eq!(r.run_id, RUN);
    assert!(
        r.waits_for_update,
        "the stage answered waitsForUpdate: true, but the composer's answer to the screen says false ({paths:?})"
    );
}

/// A home for the real `ham` program: a config that names the stand-in stage and a `credential_process` profile.
fn cli_home(fake: &Fake, label: &str) -> PathBuf {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join("config/ham")).unwrap();
    std::fs::write(
        root.join("config/ham/config.toml"),
        format!(
            "configVersion = 1\napiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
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
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {REGION}\n",
            script.display()
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    root
}

/// The real `ham` program with `args`, in a clean environment of `root` (coverage variables kept).
async fn ham_cli(root: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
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
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}

/// The stand-in stage with the queue and the hold machine, while a deploy that took the lock a minute ago holds it.
async fn updating_stage() -> Arc<Fake> {
    let fake = Fake::start_with(false).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let mut g = fake.mem.inner.lock().unwrap();
    g.update_queue = true;
    g.deploy_lock = Some(control_api::handler::DeployLock {
        value: "token=tok-b1053\nholder=laptop:4242\nroute=runner\nstarted=2026-12-05T16:00:00Z"
            .into(),
        written_epoch_s: Some(now - 60),
    });
    drop(g);
    fake
}

const START: &[&str] = &[
    "Add a function",
    "--s3-only",
    "--direct",
    "--no-rules",
    "--no-follow",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1053_the_start_line_of_a_queued_run_says_on_stderr_that_it_waits_for_the_update() {
    let fake = updating_stage().await;
    let root = cli_home(&fake, "b1053-cli-line");
    let o = ham_cli(&root, START).await;
    let (out, err) = (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    );
    assert_eq!(o.status.code(), Some(10), "an active run\n{out}\n{err}");
    assert!(out.starts_with("started run "), "{out}\n{err}");
    assert!(
        err.lines()
            .any(|l| l == format!("ham: {}", ham::cli::UPDATE_WAIT_WORDS)),
        "{err}"
    );
    assert_eq!(
        fake.mem.inner.lock().unwrap().held.len(),
        1,
        "the stage holds the run"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1053_the_json_start_line_of_a_queued_run_carries_waits_for_update() {
    let fake = updating_stage().await;
    let root = cli_home(&fake, "b1053-cli-json");
    let mut args = START.to_vec();
    args.push("--json");
    let o = ham_cli(&root, &args).await;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(10), "{out}\n{err}");
    let line: serde_json::Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(line["waitsForUpdate"], json!(true), "{line}");
    assert_eq!(line["status"], json!("active"), "{line}");
    // the stage open again: the start line of before, without the member
    fake.mem.inner.lock().unwrap().deploy_lock = None;
    let mut args = vec!["Add another function"];
    args.extend_from_slice(&START[1..]);
    args.push("--json");
    let o = ham_cli(&root, &args).await;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let line: serde_json::Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert!(line.get("waitsForUpdate").is_none(), "{line}");
}

/// A held run whose own condition came true while a deploy held the stage carries its condition and `updateWaitSince`: the list names the
/// wait for the update, which is what the run waits for now.
#[test]
fn b1053_a_held_run_whose_own_condition_came_true_during_the_update_is_listed_as_waiting_for_the_update()
 {
    let mut v = serde_json::to_value(summary("active", Some("2026-12-05T16:01:00Z"))).unwrap();
    v["startWhen"] = json!({"at": "2026-12-05T16:00:30Z"});
    let line = ham::cli::runs_line(&serde_json::from_value(v.clone()).unwrap());
    assert!(
        line.contains("waits for the stage's update (since 2026-12-05T16:01:00Z)"),
        "{line}"
    );
    assert!(!line.contains("waits to start at"), "{line}");
    v["status"] = json!("blocked");
    let line = ham::cli::runs_line(&serde_json::from_value(v).unwrap());
    assert!(
        line.contains("did not start (waited for the stage's update)"),
        "{line}"
    );
}
