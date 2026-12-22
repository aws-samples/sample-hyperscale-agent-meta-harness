//! Issue 1472: parallel starts and the credential process. A burst of `ham run` starts from one host ran the profile's `credential_process`
//! once for each start, and the identity broker behind it refused most of them (`ThrottlingException: Rate exceeded`). The client gains a
//! switch, `aws_env_credentials = "first"` in config.toml or `HAMH_AWS_ENV_CREDENTIALS=first` for one process, under which a complete pair of
//! `AWS_*` environment credentials signs for every backend and no credential process runs; the default (`when_no_profile`) keeps the order
//! of before, so a named profile wins. One command resolves the credentials of a profile once, whatever number of backends name it. An
//! `AWS_CREDENTIAL_EXPIRATION` in the past is refused before anything is sent.
//!
//! Every test runs the compiled `ham` against a loopback stand-in stage that records the access key id of each signature; the profile's
//! `credential_process` is a shell script that appends a line for each run of it. The stand-in keys are built from parts at run time and are
//! no AWS keys. Nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The switch of issue 1472 for one process.
const SWITCH: &str = "HAMH_AWS_ENV_CREDENTIALS";
/// The profile the config names.
const PROFILE: &str = "burst";
const MODEL: &str = "global.anthropic.claude-sonnet-5-5";

/// A stand-in access key id: not an AWS key, built at run time (Change rule 4).
fn key_id(part: &str) -> String {
    ["AKID", "TEST", part].concat()
}

/// A stand-in secret or token: not an AWS value.
fn stand_in(part: &str) -> String {
    ["stand", "-in-", part].concat()
}

fn profile_key() -> String {
    key_id("I1472PROFILE")
}

fn env_key() -> String {
    key_id("I1472ENVIRON")
}

/// The environment of a person who exported credentials: a complete pair and a session token.
fn env_pair() -> Vec<(String, String)> {
    vec![
        ("AWS_ACCESS_KEY_ID".into(), env_key()),
        ("AWS_SECRET_ACCESS_KEY".into(), stand_in("env-secret")),
        ("AWS_SESSION_TOKEN".into(), stand_in("env-token")),
    ]
}

/// [`env_pair`] with the switch set to `first`.
fn env_first() -> Vec<(String, String)> {
    let mut extra = env_pair();
    extra.push((SWITCH.into(), "first".into()));
    extra
}

fn version() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../VERSION"))
        .unwrap()
        .trim()
        .to_string()
}

/// One request the stand-in stage got: method, route (path without the query) and the access key id of its signature.
#[derive(Clone, Debug)]
struct Hit {
    method: String,
    route: String,
    key_id: Option<String>,
}

/// A loopback stand-in stage. It never throttles: every start is accepted with a run id of its own. `expired` answers every call as a
/// gateway answers a lapsed sign-in (403 without the version header).
struct Stage {
    endpoint: String,
    hits: Arc<Mutex<Vec<Hit>>>,
    issued: Arc<Mutex<Vec<String>>>,
}

impl Stage {
    fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap().clone()
    }

    fn starts(&self) -> Vec<Hit> {
        self.hits()
            .into_iter()
            .filter(|h| h.method == "POST" && h.route.ends_with("/v1/direct/runs"))
            .collect()
    }

    fn issued(&self) -> BTreeSet<String> {
        self.issued.lock().unwrap().iter().cloned().collect()
    }
}

/// The value of the header `name` of a request head.
fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.trim()
            .eq_ignore_ascii_case(name)
            .then(|| v.trim().to_string())
    })
}

fn key_of(head: &str) -> Option<String> {
    header(head, "authorization").and_then(|v| {
        v.strip_prefix("AWS4-HMAC-SHA256 Credential=")
            .and_then(|rest| rest.split('/').next())
            .map(str::to_string)
    })
}

/// The answer of the stand-in to one call.
fn answer(
    method: &str,
    route: &str,
    counter: &AtomicU64,
    issued: &Mutex<Vec<String>>,
) -> (&'static str, Value) {
    match (method, route) {
        ("POST", r) if r.ends_with("/v1/direct/runs") => {
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            let id = format!("01K6A{n:021}");
            issued.lock().unwrap().push(id.clone());
            ("201 Created", json!({"runId": id, "status": "active"}))
        }
        ("GET", r) if r.ends_with("/v1/runs") => ("200 OK", json!({"runs": []})),
        ("GET", r) if r.ends_with("/v1/whoami") => {
            // A stand-in account, made at run time: no account number is written in the test.
            let account = "1".repeat(12);
            (
                "200 OK",
                json!({"principalArn": format!("arn:aws:sts::{account}:assumed-role/Dev/me"), "account": account}),
            )
        }
        ("GET", r) if r.ends_with("/v1/direct/models") => (
            "200 OK",
            serde_json::to_value(control_api::direct_models::stage_list(None)).unwrap(),
        ),
        ("GET", r) if r.ends_with("/v1/models") => (
            "200 OK",
            serde_json::to_value(control_api::direct_models::models_response()).unwrap(),
        ),
        ("GET", r) if r.ends_with("/v1/repos") => ("200 OK", json!({"repos": []})),
        _ => (
            "404 Not Found",
            json!({"code": "not-found", "message": "no such route"}),
        ),
    }
}

async fn serve(expired: bool) -> Stage {
    let listener = support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    let hits: Arc<Mutex<Vec<Hit>>> = Arc::default();
    let issued: Arc<Mutex<Vec<String>>> = Arc::default();
    let counter = Arc::new(AtomicU64::new(0));
    let version = version();
    let (h, i) = (Arc::clone(&hits), Arc::clone(&issued));
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = support::accept::accept_retrying(|| listener.accept()).await;
            let (hits, issued, counter, version) = (
                Arc::clone(&h),
                Arc::clone(&i),
                Arc::clone(&counter),
                version.clone(),
            );
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let end = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let want: usize = header(&head, "content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                while buf.len() < end + want {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default().to_string();
                let route = words
                    .next()
                    .unwrap_or_default()
                    .split('?')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                hits.lock().unwrap().push(Hit {
                    method: method.clone(),
                    route: route.clone(),
                    key_id: key_of(&head),
                });
                let out = if expired {
                    let text = json!({"message": "Signature expired: the security token included in the request is expired"}).to_string();
                    format!(
                        "HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                        text.len()
                    )
                } else {
                    let (status, reply) = answer(&method, &route, &counter, &issued);
                    let text = reply.to_string();
                    format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: {version}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                        text.len()
                    )
                };
                let _ = sock.write_all(out.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Stage {
        endpoint: format!("http://127.0.0.1:{port}/direct"),
        hits,
        issued,
    }
}

/// A home folder: `config.toml` holds the config, the AWS config file defines the profile [`PROFILE`] whose `credential_process` is a shell
/// script that a shell reads, and the line file counts its runs.
struct Home {
    root: support::Scratch,
    calls: PathBuf,
}

impl Home {
    fn new(label: &str, config: &str, script: &str) -> Self {
        let root = support::scratch(&format!("i1472-{label}"));
        for d in [".config/ham", "state", "cache", "downloads", "tickets"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join(".config/ham/config.toml"), config).unwrap();
        let calls = root.join("calls");
        let script = script
            .replace("@CALLS@", &calls.display().to_string())
            .replace("@TICKETS@", &root.join("tickets").display().to_string());
        let line = support::script::shell_command(&root.join("creds.sh"), &script);
        std::fs::write(
            root.join("aws-config"),
            format!("[profile {PROFILE}]\ncredential_process = {line}\nregion = us-east-1\n"),
        )
        .unwrap();
        std::fs::write(root.join("aws-credentials"), "").unwrap();
        Self { root, calls }
    }

    /// How many times the profile's credential process ran.
    fn calls(&self) -> usize {
        std::fs::read_to_string(&self.calls).map_or(0, |t| t.lines().count())
    }

    fn command(&self, args: &[&str], extra: &[(String, String)]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ham"));
        cmd.args(args).env_clear();
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        let root: &Path = &self.root;
        cmd.env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", std::env::temp_dir())
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join(".config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
            .env("AWS_CONFIG_FILE", root.join("aws-config"))
            .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .env("HAMH_NO_DEPRECATION_NOTICES", "1")
            .envs(extra.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

impl Ran {
    fn said(&self) -> String {
        format!(
            "exit {}\nstdout:\n{}\nstderr:\n{}",
            self.code, self.out, self.err
        )
    }
}

fn ran(o: std::process::Output) -> Ran {
    Ran {
        code: o.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        err: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

async fn ham(h: &Home, args: &[&str], extra: &[(String, String)]) -> Ran {
    let mut cmd = h.command(args, extra);
    tokio::task::spawn_blocking(move || ran(cmd.output().unwrap()))
        .await
        .unwrap()
}

/// A start that returns once the stage accepted it (`--no-follow --json`): the model and the engine are named, so the start asks the stage
/// for nothing before the start itself.
const START: [&str; 10] = [
    "Write one file",
    "--s3-only",
    "--direct",
    "--model",
    MODEL,
    "--engine",
    harness_protocol::direct::DIRECT_ENGINE,
    "--no-rules",
    "--no-follow",
    "--json",
];

/// What a credential process prints: credentials of the profile's own key id that last until 2099.
fn profile_json() -> String {
    format!(
        "{{\"Version\": 1, \"AccessKeyId\": \"{}\", \"SecretAccessKey\": \"{}\", \"SessionToken\": \"{}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}",
        profile_key(),
        stand_in("profile-secret"),
        stand_in("profile-token")
    )
}

/// The profile's credential process: a line for each run, then the credentials.
fn good_script() -> String {
    format!(
        "#!/bin/sh\necho run >> '@CALLS@'\necho '{}'\n",
        profile_json()
    )
}

/// The burst's credential process: each run takes the next ticket atomically (`mkdir t.<n>` for n = 1, 2, ... until one is made); tickets 1
/// to 3 get credentials, every later one is refused as the identity broker refused the burst of the issue.
fn ticket_script() -> String {
    format!(
        "#!/bin/sh\necho run >> '@CALLS@'\nn=1\nwhile ! mkdir '@TICKETS@/t.'$n 2>/dev/null; do n=$((n+1)); done\nif [ $n -le 3 ]; then\necho '{}'\nexit 0\nfi\necho 'ThrottlingException: Rate exceeded' >&2\nexit 1\n",
        profile_json()
    )
}

/// One backend at `endpoint` with the named profile, then `extra` lines.
fn one_backend(endpoint: &str, extra: &str) -> String {
    format!(
        "apiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\nawsProfile = \"{PROFILE}\"\n{extra}"
    )
}

/// Two backends that name the profile: `default` at `first` in us-east-1 and `spare` at `second` in `region`.
fn two_backends(first: &str, second: &str, region: &str) -> String {
    format!(
        "apiEndpoint = \"{first}\"\nregion = \"us-east-1\"\nawsProfile = \"{PROFILE}\"\nconfigVersion = 1\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{second}\"\nregion = \"{region}\"\nawsProfile = \"{PROFILE}\"\n"
    )
}

/// The run id of an accepted start: exit 10 (an active run) and the JSON start line.
fn accepted_id(r: &Ran) -> Option<String> {
    if r.code != 10 {
        return None;
    }
    let line: Value = serde_json::from_str(r.out.lines().next()?).ok()?;
    line["runId"].as_str().map(str::to_string)
}

/// The counts of one arm of the burst: the starts the stage accepted (unique runs whose start returned an id the stage issued), the refusals
/// whose standard error names the broker's throttling, and every other end.
fn count(stage: &Stage, ends: &[Ran]) -> (usize, usize, usize) {
    let issued = stage.issued();
    let mut accepted = BTreeSet::new();
    let (mut throttled, mut other) = (0, 0);
    for r in ends {
        match accepted_id(r) {
            Some(id) if issued.contains(&id) && accepted.insert(id.clone()) => {}
            None if r.err.contains("Rate exceeded") => throttled += 1,
            _ => other += 1,
        }
    }
    (accepted.len(), throttled, other)
}

/// 340 `ham run` processes of the built binary, all started before any is reaped, then each one's end.
fn burst(h: &Home, extra: &[(String, String)]) -> Vec<Ran> {
    let children: Vec<_> = (0..340)
        .map(|_| h.command(&START, extra).spawn().unwrap())
        .collect();
    children
        .into_iter()
        .map(|c| ran(c.wait_with_output().unwrap()))
        .collect()
}

/// One arm: a new stage and home, the burst, and the line `I1472 arm=<arm> ...` with its counts, which are returned as (starts, calls,
/// accepted, refused_throttled, other) together with the stage and the first odd ends.
async fn arm(
    name: &str,
    extra: Vec<(String, String)>,
) -> ((usize, usize, usize, usize, usize), Stage, Vec<String>) {
    let stage = serve(false).await;
    let h = Home::new(
        &format!("burst-{name}"),
        &one_backend(&stage.endpoint, ""),
        &ticket_script(),
    );
    let (ends, h) = tokio::task::spawn_blocking(move || (burst(&h, &extra), h))
        .await
        .unwrap();
    let (accepted, throttled, other) = count(&stage, &ends);
    let calls = h.calls();
    println!(
        "I1472 arm={name} starts={} calls={calls} accepted={accepted} refused_throttled={throttled} other={other}",
        ends.len()
    );
    let odd = ends
        .iter()
        .filter(|r| accepted_id(r).is_none() && !r.err.contains("Rate exceeded"))
        .take(3)
        .map(Ran::said)
        .collect();
    ((ends.len(), calls, accepted, throttled, other), stage, odd)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i1472_a_burst_of_340_parallel_starts_is_accepted_whole_with_the_environment_credentials() {
    // Arm `profile`: no keys in the environment, so every start runs the profile's credential process and the broker refuses all but three.
    let (counts, _stage, odd) = arm("profile", Vec::new()).await;
    assert_eq!(counts, (340, 340, 3, 337, 0), "{odd:?}");
    // Arm `environment`: the same config, a complete stand-in pair and a session token in each child's environment, and the switch.
    let (counts, stage, odd) = arm("environment", env_first()).await;
    assert_eq!(counts, (340, 0, 340, 0, 0), "{odd:?}");
    let starts = stage.starts();
    assert_eq!(starts.len(), 340);
    let env = env_key();
    assert!(
        starts
            .iter()
            .all(|s| s.key_id.as_deref() == Some(env.as_str())),
        "every start is signed with the environment's key id"
    );
}

/// Two backends in one config that name the same profile, one of them in another Region; one `ham runs` reads both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_two_backends_of_one_profile_run_its_credential_process_once_per_command() {
    let work = serve(false).await;
    let spare = serve(false).await;
    let h = Home::new(
        "two-backends",
        &two_backends(&work.endpoint, &spare.endpoint, "eu-west-1"),
        &good_script(),
    );
    let r = ham(&h, &["runs", "--no-runway"], &[]).await;
    assert_eq!(r.code, 0, "{}", r.said());
    let profile = profile_key();
    for stage in [&work, &spare] {
        let hits = stage.hits();
        assert!(!hits.is_empty(), "{}", r.said());
        assert!(
            hits.iter()
                .all(|x| x.key_id.as_deref() == Some(profile.as_str())),
            "{hits:?}"
        );
    }
    assert_eq!(
        h.calls(),
        1,
        "one resolution for the profile of both backends\n{}",
        r.said()
    );
}

/// The default keeps the order of before: with keys in the environment and a named profile, the profile's process runs and its key id
/// signs, whether the key is unset or says `when_no_profile`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_by_default_a_named_profile_signs_although_the_environment_holds_keys() {
    for extra in [
        "",
        "configVersion = 1\naws_env_credentials = \"when_no_profile\"\n",
    ] {
        let stage = serve(false).await;
        let h = Home::new(
            "default",
            &one_backend(&stage.endpoint, extra),
            &good_script(),
        );
        let r = ham(&h, &START, &env_pair()).await;
        assert_eq!(r.code, 10, "{extra:?}\n{}", r.said());
        assert_eq!(h.calls(), 1, "{extra:?}");
        let starts = stage.starts();
        assert_eq!(starts.len(), 1, "{extra:?}");
        assert_eq!(starts[0].key_id, Some(profile_key()), "{extra:?}");
    }
}

/// `aws_env_credentials = "first"` in the file, in either spelling: the environment signs and no credential process runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_first_in_the_file_signs_with_the_environment_and_runs_no_process() {
    for line in [
        "aws_env_credentials = \"first\"\n",
        "awsEnvCredentials = \"first\"\n",
    ] {
        let stage = serve(false).await;
        let config = one_backend(&stage.endpoint, &format!("configVersion = 1\n{line}"));
        let h = Home::new("first-file", &config, &good_script());
        let r = ham(&h, &START, &env_pair()).await;
        assert_eq!(r.code, 10, "{line:?}\n{}", r.said());
        assert_eq!(h.calls(), 0, "{line:?}");
        let starts = stage.starts();
        assert_eq!(starts.len(), 1, "{line:?}");
        assert_eq!(starts[0].key_id, Some(env_key()), "{line:?}");
    }
}

/// `HAMH_AWS_ENV_CREDENTIALS=when_no_profile` wins over `"first"` in the file for that process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_the_variable_wins_over_the_file() {
    let stage = serve(false).await;
    let config = one_backend(
        &stage.endpoint,
        "configVersion = 1\naws_env_credentials = \"first\"\n",
    );
    let h = Home::new("variable-wins", &config, &good_script());
    let mut extra = env_pair();
    extra.push((SWITCH.into(), "when_no_profile".into()));
    let r = ham(&h, &START, &extra).await;
    assert_eq!(r.code, 10, "{}", r.said());
    assert_eq!(h.calls(), 1);
    assert_eq!(stage.starts()[0].key_id, Some(profile_key()));
}

/// Under `first`, a pair that aws-config would not read never displaces the named profile: the key id alone, a blank secret, or the two
/// names aws-config does not read. A secret under `SECRET_ACCESS_KEY`, which aws-config reads after `AWS_SECRET_ACCESS_KEY`, completes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_an_incomplete_pair_under_first_keeps_the_named_profile() {
    let pair = |a: &str, s: &str, secret: &str| {
        vec![
            (a.to_string(), env_key()),
            (s.to_string(), secret.to_string()),
        ]
    };
    let cases: Vec<(Vec<(String, String)>, bool)> = vec![
        (vec![("AWS_ACCESS_KEY_ID".into(), env_key())], false),
        (
            pair("AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "  "),
            false,
        ),
        (
            pair("AWS_ACCESS_KEY", "AWS_SECRET_KEY", &stand_in("env-secret")),
            false,
        ),
        (
            pair(
                "AWS_ACCESS_KEY_ID",
                "SECRET_ACCESS_KEY",
                &stand_in("env-secret"),
            ),
            true,
        ),
    ];
    for (mut extra, env_signs) in cases {
        let names: Vec<String> = extra.iter().map(|(k, _)| k.clone()).collect();
        extra.push((SWITCH.into(), "first".into()));
        let stage = serve(false).await;
        let h = Home::new(
            "incomplete",
            &one_backend(&stage.endpoint, ""),
            &good_script(),
        );
        let r = ham(&h, &START, &extra).await;
        assert_eq!(r.code, 10, "{names:?}\n{}", r.said());
        let (want, calls) = if env_signs {
            (env_key(), 0)
        } else {
            (profile_key(), 1)
        };
        assert_eq!(stage.starts()[0].key_id, Some(want), "{names:?}");
        assert_eq!(h.calls(), calls, "{names:?}");
    }
}

fn utc(secs: i64) -> String {
    harness_protocol::common::rfc3339_of_unix(secs)
}

fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// Neither stream holds the environment's key id, secret or token, nor `value` (the value of `AWS_CREDENTIAL_EXPIRATION`).
fn assert_no_values(r: &Ran, value: &str) {
    for stream in [&r.out, &r.err] {
        for v in [
            env_key(),
            stand_in("env-secret"),
            stand_in("env-token"),
            value.to_string(),
        ] {
            assert!(!stream.contains(&v), "{v:?} is in the output:\n{stream}");
        }
    }
}

/// `AWS_CREDENTIAL_EXPIRATION` of the selected environment credentials: in the past, the start is refused and nothing reaches the stage;
/// a value that is not a time is refused with a sentence that names the variable; absent or later (`Z` or an offset), the credentials sign.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_the_expiry_of_environment_credentials_is_checked_before_anything_is_sent() {
    // The past time is given with an offset, so the UTC time the refusal names (`...Z`) is no copy of the variable's value.
    let past_z = utc(now() - 3_600);
    let past = past_z.replace('Z', "+00:00");
    let expired = format!("the AWS_* environment credentials expired at {past_z}");
    let refused = [
        (past.as_str(), expired.as_str()),
        ("next tuesday", "AWS_CREDENTIAL_EXPIRATION"),
        ("2026-13-45T99:00:00Z", "AWS_CREDENTIAL_EXPIRATION"),
    ];
    for (value, words) in refused {
        let stage = serve(false).await;
        let h = Home::new("expiry", &one_backend(&stage.endpoint, ""), &good_script());
        let mut extra = env_first();
        extra.push(("AWS_CREDENTIAL_EXPIRATION".into(), value.to_string()));
        let r = ham(&h, &START, &extra).await;
        assert_ne!(r.code, 10, "{value:?}\n{}", r.said());
        assert!(r.err.contains(words), "{value:?}\n{}", r.said());
        assert!(stage.hits().is_empty(), "{value:?}: {:?}", stage.hits());
        assert_eq!(h.calls(), 0, "{value:?}");
        assert_no_values(&r, value);
    }
    let later = utc(now() + 3_600);
    for value in [
        None,
        Some(later.as_str()),
        Some("2099-01-01T02:00:00+02:00"),
    ] {
        let stage = serve(false).await;
        let h = Home::new(
            "expiry-ok",
            &one_backend(&stage.endpoint, ""),
            &good_script(),
        );
        let mut extra = env_first();
        if let Some(v) = value {
            extra.push(("AWS_CREDENTIAL_EXPIRATION".into(), v.to_string()));
        }
        let r = ham(&h, &START, &extra).await;
        assert_eq!(r.code, 10, "{value:?}\n{}", r.said());
        assert_eq!(stage.starts()[0].key_id, Some(env_key()), "{value:?}");
    }
}

/// A value of the setting or of the variable that is neither `when_no_profile` nor `first` is refused before any call, with one sentence
/// that names the setting or the variable and the two values; `ham config set` takes the two words and refuses another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_a_bad_value_of_the_setting_or_the_variable_is_refused_before_any_call() {
    let stage = serve(false).await;
    let config = one_backend(
        &stage.endpoint,
        "configVersion = 1\naws_env_credentials = \"always\"\n",
    );
    let h = Home::new("bad-file", &config, &good_script());
    let r = ham(&h, &START, &env_pair()).await;
    assert_ne!(r.code, 10, "{}", r.said());
    for w in ["aws_env_credentials", "when_no_profile", "first"] {
        assert!(r.err.contains(w), "{w}\n{}", r.said());
    }
    let stage2 = serve(false).await;
    let h2 = Home::new(
        "bad-variable",
        &one_backend(&stage2.endpoint, ""),
        &good_script(),
    );
    let mut extra = env_pair();
    extra.push((SWITCH.into(), "yes".into()));
    let r2 = ham(&h2, &START, &extra).await;
    assert_ne!(r2.code, 10, "{}", r2.said());
    for w in [SWITCH, "when_no_profile", "first"] {
        assert!(r2.err.contains(w), "{w}\n{}", r2.said());
    }
    assert!(stage.hits().is_empty() && stage2.hits().is_empty());
    assert_eq!(h.calls() + h2.calls(), 0);
    let set = ham(&h2, &["config", "set", "aws_env_credentials", "first"], &[]).await;
    assert_eq!(set.code, 0, "{}", set.said());
    let get = ham(&h2, &["config", "get", "aws_env_credentials"], &[]).await;
    assert_eq!(get.out.trim(), "first", "{}", get.said());
    let bad = ham(
        &h2,
        &["config", "set", "aws_env_credentials", "always"],
        &[],
    )
    .await;
    assert_ne!(bad.code, 0, "{}", bad.said());
    assert!(
        bad.err.contains("when_no_profile") && bad.err.contains("first"),
        "{}",
        bad.said()
    );
}

/// Under `first` with a named profile and keys in the environment, `ham doctor`'s identity line names the source, and the hint of a lapsed
/// sign-in names the environment and the way back, never `aws sso login`; the default keeps the hint of before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1472_doctor_and_the_sign_in_hint_name_the_environment_under_first() {
    let stage = serve(false).await;
    let h = Home::new("doctor", &one_backend(&stage.endpoint, ""), &good_script());
    let d = ham(&h, &["doctor"], &env_first()).await;
    let identity = d
        .out
        .lines()
        .find(|l| l.contains(" identity "))
        .unwrap_or_else(|| panic!("no identity line\n{}", d.said()));
    assert!(identity.starts_with("PASS"), "{identity}");
    assert!(
        identity.contains(&format!(
            "signed with the AWS_* environment variables; the profile {PROFILE} is not read"
        )),
        "{identity}"
    );
    assert_eq!(h.calls(), 0);
    assert_no_values(&d, "no value");
    // Two backends, one of which answers as a gateway answers a lapsed sign-in: its banner of `ham runs` names the environment.
    let lapsed = serve(true).await;
    let h = Home::new(
        "hint",
        &two_backends(&stage.endpoint, &lapsed.endpoint, "us-east-1"),
        &good_script(),
    );
    let r = ham(&h, &["runs", "--no-runway"], &env_first()).await;
    let banner = r
        .err
        .lines()
        .find(|l| l.starts_with("spare: "))
        .unwrap_or_else(|| panic!("no banner of spare\n{}", r.said()));
    assert!(!banner.contains("aws sso login"), "{banner}");
    for w in ["AWS_* environment variables", SWITCH, "unset"] {
        assert!(banner.contains(w), "{w}: {banner}");
    }
    assert_no_values(&r, "no value");
    let r = ham(&h, &["runs", "--no-runway"], &env_pair()).await;
    let banner = r
        .err
        .lines()
        .find(|l| l.starts_with("spare: "))
        .unwrap_or_else(|| panic!("no banner of spare\n{}", r.said()));
    assert!(
        banner.contains(&format!("aws sso login --profile {PROFILE}")),
        "{banner}"
    );
}

/// The banner of the backend `spare` that `ham runs` prints in the home `h` with `extra` in the environment.
async fn spare_banner(h: &Home, extra: &[(String, String)]) -> String {
    let r = ham(h, &["runs", "--no-runway"], extra).await;
    assert_no_values(&r, "no value");
    r.err
        .lines()
        .find(|l| l.starts_with("spare: "))
        .unwrap_or_else(|| panic!("no banner of spare\n{}", r.said()))
        .to_string()
}

/// Review of issue 1472, finding 4: the hint of a lapsed sign-in names the way back to the profile by where `first` came from. From
/// `HAMH_AWS_ENV_CREDENTIALS`, unsetting the `AWS_*` variables or that variable signs with the profile again. From config.toml, unsetting the
/// variable changes nothing, so the hint names `ham config set aws_env_credentials when_no_profile` and
/// `HAMH_AWS_ENV_CREDENTIALS=when_no_profile`. Neither names `aws sso login`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1472fix_the_sign_in_hint_names_the_way_back_by_where_first_came_from() {
    let stage = serve(false).await;
    let lapsed = serve(true).await;
    // `first` from the variable.
    let h = Home::new(
        "hint-variable",
        &two_backends(&stage.endpoint, &lapsed.endpoint, "us-east-1"),
        &good_script(),
    );
    let banner = spare_banner(&h, &env_first()).await;
    assert!(!banner.contains("aws sso login"), "{banner}");
    for w in [
        "AWS_* environment variables",
        "export them again",
        &format!("unset them or {SWITCH}"),
        &format!("the profile {PROFILE}"),
    ] {
        assert!(banner.contains(w), "{w}: {banner}");
    }
    // `first` from config.toml, no variable.
    let config = two_backends(&stage.endpoint, &lapsed.endpoint, "us-east-1").replacen(
        "configVersion = 1\n",
        "configVersion = 1\naws_env_credentials = \"first\"\n",
        1,
    );
    let h = Home::new("hint-file", &config, &good_script());
    let banner = spare_banner(&h, &env_pair()).await;
    assert!(!banner.contains("aws sso login"), "{banner}");
    // With `first` from the file alone, unsetting the variable changes nothing: the hint must not offer it.
    assert!(
        !banner.contains(&format!("unset them or {SWITCH}")),
        "{banner}"
    );
    for w in [
        "AWS_* environment variables",
        "export them again",
        "config.toml",
        "`ham config set aws_env_credentials when_no_profile`",
        &format!("{SWITCH}=when_no_profile"),
        &format!("the profile {PROFILE}"),
    ] {
        assert!(banner.contains(w), "{w}: {banner}");
    }
    assert_eq!(h.calls(), 0, "the environment signs: no process runs");
    // An empty variable is no setting (`aws_env_credentials` reads it as unset): `first` still comes from the file, and so does the hint.
    let mut extra = env_pair();
    extra.push((SWITCH.into(), String::new()));
    let empty = spare_banner(&h, &extra).await;
    assert_eq!(empty, banner, "an empty {SWITCH} is the file's hint");
}

/// Review of the fixes of issue 1472: `first` from the variable while config.toml says `first` too. Unsetting the variable then leaves the
/// file's `first`, so the hint, which cannot tell whether the file says it, also names the ways that work against the file:
/// `HAMH_AWS_ENV_CREDENTIALS=when_no_profile` and `ham config set aws_env_credentials when_no_profile`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1472fix_the_hint_under_the_variable_also_names_the_way_past_the_file() {
    let stage = serve(false).await;
    let lapsed = serve(true).await;
    let config = two_backends(&stage.endpoint, &lapsed.endpoint, "us-east-1").replacen(
        "configVersion = 1\n",
        "configVersion = 1\naws_env_credentials = \"first\"\n",
        1,
    );
    let h = Home::new("hint-both", &config, &good_script());
    let banner = spare_banner(&h, &env_first()).await;
    assert!(!banner.contains("aws sso login"), "{banner}");
    for w in [
        "AWS_* environment variables",
        &format!("unset them or {SWITCH}"),
        &format!("{SWITCH}=when_no_profile"),
        "`ham config set aws_env_credentials when_no_profile`",
    ] {
        assert!(banner.contains(w), "{w}: {banner}");
    }
    assert_eq!(h.calls(), 0, "the environment signs: no process runs");
}

/// Review of the fixes of issue 1472, the user guide's claim: with no profile in config.toml the `AWS_*` variables sign through aws-config's
/// own environment step, which reads no `AWS_CREDENTIAL_EXPIRATION`, so ham sends the start and leaves the refusal to the stage. This pins
/// the code as it was before the fixes; it is the claim's proof, not a change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1472fix_with_no_profile_an_expired_environment_set_is_sent() {
    for switch in [None, Some("first")] {
        let stage = serve(false).await;
        let config = format!(
            "apiEndpoint = \"{}\"\nregion = \"us-east-1\"\n",
            stage.endpoint
        );
        let h = Home::new("no-profile-expired", &config, &good_script());
        let mut extra = env_pair();
        extra.push(("AWS_CREDENTIAL_EXPIRATION".into(), utc(now() - 3600)));
        if let Some(s) = switch {
            extra.push((SWITCH.into(), s.into()));
        }
        let r = ham(&h, &START, &extra).await;
        assert_eq!(r.code, 10, "{switch:?}\n{}", r.said());
        let starts = stage.starts();
        assert_eq!(starts.len(), 1, "{switch:?}");
        assert_eq!(starts[0].key_id, Some(env_key()), "{switch:?}");
        assert_eq!(h.calls(), 0, "{switch:?}");
    }
}
