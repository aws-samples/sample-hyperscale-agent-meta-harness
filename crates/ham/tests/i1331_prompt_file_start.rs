//! Issue 1331: the compiled `ham`, as a script on a Linux host runs it, against the loopback stand-in of a stage. A prompt longer than one
//! argument can be (131,072 bytes on Linux) starts a run from `--prompt-file <path>` and from `--prompt -` with standard input piped, and the
//! start request carries it unchanged but for the final line breaks. A prompt that the request cannot carry, and a whole request over the
//! limit (a prompt that fits alone beside a large rules folder), exit 2 with the size and the limit, and the stand-in gets no start request.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use support::{AKID, Fake, REGION, SECRET, TOKEN};

/// A model this client lists as selectable, by its full id.
const MODEL: &str = "us.openai.gpt-6.1-sol";
const STARTS: &str = "/v1/direct/runs";
const CHECKS: &str = "/v1/direct/runs/check";
const LIMIT: &str = "6,225,920 bytes";
const MAX: usize = harness_protocol::direct::MAX_REQUEST_BYTES;

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> PathBuf {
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
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            script.display(),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    root
}

/// The program with `args` and, when given, `input` piped to its standard input (else no standard input), ended after 60 s.
async fn ham(root: &Path, args: &[&str], input: Option<Vec<u8>>) -> Output {
    let root = root.to_path_buf();
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let run = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_ham"));
        cmd.env_clear();
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        cmd.args(&args)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("TMPDIR", &root)
            .env("HOME", &root)
            .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
            .env("AWS_CONFIG_FILE", root.join("aws-config"))
            .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let writer = input.map(|bytes| {
            let mut stdin = child.stdin.take().unwrap();
            // The program may stop reading early (a prompt over the limit): a broken pipe here is that, not a failure.
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            })
        });
        let out = child.wait_with_output().unwrap();
        if let Some(w) = writer {
            w.join().unwrap();
        }
        out
    });
    tokio::time::timeout(std::time::Duration::from_secs(60), run)
        .await
        .expect("the command did not return within 60 s")
        .unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// The quiet options of a start that returns after its line.
const QUIET: [&str; 7] = [
    "--s3-only",
    "--direct",
    "--model",
    MODEL,
    "--goal",
    "off",
    "--no-follow",
];

fn line(lead: &[&'static str], extra: &[&'static str]) -> Vec<&'static str> {
    let mut v = lead.to_vec();
    v.extend_from_slice(&QUIET);
    v.extend_from_slice(extra);
    v.push("--json");
    v
}

/// A brief of 200,000 bytes, longer than one argument may be: lines with quotes, backslashes and a character outside ASCII, then two
/// final line breaks. Returns the file's bytes and the prompt the run must get.
fn brief() -> (String, String) {
    let mut body = String::from("# Brief é\n");
    let mut n = 0;
    while body.len() < 199_900 {
        body.push_str(&format!(
            "Step {n}: keep the \"suite\" green; C:\\work is a path.\n"
        ));
        n += 1;
    }
    body.push_str(&"z".repeat(199_998 - body.len()));
    let file = format!("{body}\n\n");
    assert_eq!(file.len(), 200_000);
    assert!(file.len() > 131_072, "longer than one Linux argument");
    (file, body)
}

fn sent_prompt(fake: &Fake) -> String {
    let posts = fake.mem.posts(STARTS);
    assert_eq!(posts.len(), 1, "one start request");
    let body: serde_json::Value = serde_json::from_slice(&posts[0].body).unwrap();
    body["prompt"].as_str().unwrap().to_string()
}

fn run_of(o: &Output) -> String {
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let first: serde_json::Value =
        serde_json::from_str(out.lines().next().unwrap_or("{}")).unwrap();
    first["runId"]
        .as_str()
        .unwrap_or_else(|| panic!("no run id\n{}", said(o)))
        .to_string()
}

/// The run delivered a head, as a finished delivery leaves it, so `ham continue` can start from it.
fn deliver(fake: &Fake, run: &str) {
    fake.mem.finish_run(run);
    let head = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
    let mut b = format!("# v2 git bundle\n{head} refs/heads/harness/{run}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    fake.mem
        .put_object(&harness_protocol::store::s3::verified_bundle_key(run), b);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1331_a_200000_byte_prompt_file_reaches_the_start_request_unchanged() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1331-file");
    let (text, want) = brief();
    let path = root.join("INT10-brief.md");
    std::fs::write(&path, &text).unwrap();
    let p = path.display().to_string();
    let o = ham(
        &root,
        &line(
            &["--prompt-file", Box::leak(p.into_boxed_str())],
            &["--no-rules"],
        ),
        None,
    )
    .await;
    assert_eq!(
        o.status.code(),
        Some(10),
        "the code of an active run\n{}",
        said(&o)
    );
    assert_eq!(sent_prompt(&fake), want, "the prompt travels whole");
    let stored = fake.mem.stored_request_of(&run_of(&o));
    assert_eq!(stored["prompt"].as_str().unwrap(), want);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1331_a_200000_byte_prompt_on_piped_standard_input_reaches_the_start_request_unchanged() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1331-stdin");
    let (text, want) = brief();
    let o = ham(
        &root,
        &line(&["--prompt", "-"], &["--no-rules"]),
        Some(text.into_bytes()),
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(sent_prompt(&fake), want, "the prompt travels whole");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1331_a_follow_up_and_a_check_take_the_prompt_from_a_file_and_from_standard_input() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1331-follow");
    let (text, want) = brief();
    let path = root.join("next.md");
    std::fs::write(&path, &text).unwrap();
    let p: &'static str = Box::leak(path.display().to_string().into_boxed_str());
    let first = ham(&root, &line(&["first run"], &["--no-rules"]), None).await;
    let run: &'static str = Box::leak(run_of(&first).into_boxed_str());
    deliver(&fake, run);
    // A follow-up without a terminal opens no editor: the file is its text.
    let o = ham(
        &root,
        &[
            "continue",
            run,
            "--prompt-file",
            p,
            "--s3-only",
            "--model",
            MODEL,
            "--no-rules",
            "--goal",
            "off",
            "--no-follow",
            "--json",
        ],
        None,
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let posts = fake.mem.posts(STARTS);
    assert_eq!(posts.len(), 2, "{}", said(&o));
    let body: serde_json::Value = serde_json::from_slice(&posts[1].body).unwrap();
    assert_eq!(body["prompt"].as_str().unwrap(), want);
    assert_eq!(body["continueFrom"]["runId"], run);
    let o = ham(
        &root,
        &[
            "continue",
            run,
            "--prompt",
            "-",
            "--s3-only",
            "--model",
            MODEL,
            "--no-rules",
            "--goal",
            "off",
            "--no-follow",
            "--json",
        ],
        Some(text.clone().into_bytes()),
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let posts = fake.mem.posts(STARTS);
    assert_eq!(posts.len(), 3, "{}", said(&o));
    let body: serde_json::Value = serde_json::from_slice(&posts[2].body).unwrap();
    assert_eq!(body["prompt"].as_str().unwrap(), want);
    // The check of a start sends the same prompt to the check and starts nothing.
    let o = ham(
        &root,
        &[
            "--prompt",
            "-",
            "--s3-only",
            "--direct",
            "--model",
            MODEL,
            "--no-rules",
            "--check",
            "--json",
        ],
        Some(text.into_bytes()),
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let checks = fake.mem.posts(CHECKS);
    assert_eq!(checks.len(), 1, "{}", said(&o));
    let body: serde_json::Value = serde_json::from_slice(&checks[0].body).unwrap();
    assert_eq!(body["prompt"].as_str().unwrap(), want);
    assert_eq!(fake.mem.posts(STARTS).len(), 3, "a check starts nothing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1331_an_empty_source_exits_2_and_nothing_is_sent() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1331-empty");
    let path = root.join("empty.md");
    std::fs::write(&path, "\n\n").unwrap();
    let p: &'static str = Box::leak(path.display().to_string().into_boxed_str());
    let o = ham(&root, &line(&["--prompt-file", p], &["--no-rules"]), None).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(
        stderr(&o).contains(p) && stderr(&o).contains("empty"),
        "{}",
        said(&o)
    );
    let o = ham(
        &root,
        &line(&["--prompt", "-"], &["--no-rules"]),
        Some(Vec::new()),
    )
    .await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(stderr(&o).contains("standard input"), "{}", said(&o));
    let bad = root.join("latin1.md");
    std::fs::write(&bad, b"caf\xe9\n").unwrap();
    let b: &'static str = Box::leak(bad.display().to_string().into_boxed_str());
    let o = ham(&root, &line(&["--prompt-file", b], &["--no-rules"]), None).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(
        stderr(&o).contains(b) && stderr(&o).contains("UTF-8"),
        "{}",
        said(&o)
    );
    assert!(
        fake.mem.seen().iter().all(|s| !s.path.starts_with("/v1/")),
        "nothing reached the stage"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1331_a_prompt_over_the_limit_exits_2_and_the_stage_gets_no_start_request() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1331-over");
    let path = root.join("huge.md");
    std::fs::write(&path, "a".repeat(MAX + 1)).unwrap();
    let p: &'static str = Box::leak(path.display().to_string().into_boxed_str());
    let o = ham(&root, &line(&["--prompt-file", p], &["--no-rules"]), None).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    let e = stderr(&o);
    assert!(
        e.contains("6,225,921 bytes") && e.contains(LIMIT) && e.contains("--attach"),
        "{e}"
    );
    let o = ham(
        &root,
        &line(&["--prompt", "-"], &["--no-rules"]),
        Some("b".repeat(MAX + 4096).into_bytes()),
    )
    .await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    let e = stderr(&o);
    assert!(e.contains("standard input") && e.contains(LIMIT), "{e}");
    // A sparse file of 1 GiB holds no data block: it is refused by its size, before a byte of it is read.
    let sparse = root.join("sparse.md");
    std::fs::File::create(&sparse)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    let s: &'static str = Box::leak(sparse.display().to_string().into_boxed_str());
    let started = std::time::Instant::now();
    let o = ham(&root, &line(&["--prompt-file", s], &["--no-rules"]), None).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    let e = stderr(&o);
    assert!(
        e.contains("1,073,741,824 bytes") && e.contains(LIMIT),
        "{e}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert!(fake.mem.posts(STARTS).is_empty(), "no start request");
    assert!(
        fake.mem.seen().iter().all(|s| !s.path.starts_with("/v1/")),
        "nothing reached the stage"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1331_a_request_over_the_limit_exits_2_with_its_size_and_the_stage_gets_no_start_request()
{
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1331-request");
    // The prompt fits alone (half the limit); the rules folder holds the other half and more.
    let path = root.join("half.md");
    std::fs::write(&path, "p".repeat(MAX / 2)).unwrap();
    let rules = root.join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(
        rules.join("00-big.md"),
        format!("# Rules\n{}\n", "r".repeat(MAX / 2 + 1024)),
    )
    .unwrap();
    let p: &'static str = Box::leak(path.display().to_string().into_boxed_str());
    let r: &'static str = Box::leak(rules.display().to_string().into_boxed_str());
    for (what, args, input) in [
        (
            "a start",
            line(&["--prompt-file", p], &["--rules", r]),
            None,
        ),
        (
            "a start from standard input",
            line(&["--prompt", "-"], &["--rules", r]),
            Some("p".repeat(MAX / 2).into_bytes()),
        ),
        (
            "a check",
            vec![
                "--prompt-file",
                p,
                "--s3-only",
                "--direct",
                "--model",
                MODEL,
                "--rules",
                r,
                "--check",
            ],
            None,
        ),
    ] {
        let o = ham(&root, &args, input).await;
        assert_eq!(o.status.code(), Some(2), "{what}: {}", said(&o));
        let e = stderr(&o);
        assert!(
            e.contains("the request is ") && e.contains(LIMIT),
            "{what}: {e}"
        );
        assert!(e.contains("The largest part is"), "{what}: {e}");
    }
    // A request over the limit with the prompt given as text is refused the same way, before anything is sent: two rule files that each fit.
    let two = root.join("two-rules");
    std::fs::create_dir_all(&two).unwrap();
    for name in ["00-a.md", "01-b.md"] {
        std::fs::write(
            two.join(name),
            format!("# Rules\n{}\n", "r".repeat(MAX / 2 + 1024)),
        )
        .unwrap();
    }
    let t: &'static str = Box::leak(two.display().to_string().into_boxed_str());
    let o = ham(&root, &line(&["short prompt"], &["--rules", t]), None).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    let e = stderr(&o);
    assert!(e.contains("the request is ") && e.contains(LIMIT), "{e}");
    assert!(fake.mem.posts(STARTS).is_empty(), "no start request");
    assert!(fake.mem.posts(CHECKS).is_empty(), "no check request");
}
