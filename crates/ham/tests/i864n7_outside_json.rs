//! Issue 864, point N7: the JSON of `ham watch --json` (its last line) and of `ham pull --json` carries `outsidePrompts`, the number of
//! the card's `Outside` row: the run's total tokens minus the service's `cost.answeredTokens`. The member is there exactly when the card
//! shows the row, with the row's number, and absent (never 0, never null) when the stage sent no `answeredTokens`, when nothing is
//! outside the answered prompts, when the difference is not below the total, and when the stage reported no usage.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{WatchOptions, watch};
use harness_protocol::common::Usage;
use harness_protocol::direct::DirectOutcome;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN, creds};

/// One session of 1,941,678 tokens, the total of the card tests of the `Outside` row.
const SESSION: Usage = Usage {
    input_tokens: 141_678,
    output_tokens: 100_000,
    cache_read_input_tokens: 1_700_000,
    cache_write_input_tokens: 0,
};
const TOTAL: u64 = 1_941_678;
/// The tokens of the prompts that answered, as the service sums them.
const ANSWERED: u64 = 1_727_891;
/// The card's `Outside` row: 1,941,678 - 1,727,891.
const OUTSIDE: u64 = 213_787;

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

/// A finished direct run; `usage` false records none, `answered` is the number its turn declared, if any.
async fn finished_run(fake: &Fake, prompt: &str, usage: bool, answered: Option<u64>) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let run = api(fake)
        .start_direct_run(&req, &format!("k-{}", prompt.replace(' ', "-")))
        .await
        .unwrap()
        .run_id;
    fake.mem
        .complete_direct_run_on(&run, support::MODEL, DirectOutcome::ReportedDone, None);
    if usage {
        fake.mem.record_direct_usage(&run, support::MODEL, SESSION);
    }
    if let Some(n) = answered {
        fake.mem.record_direct_answered(&run, n);
    }
    run
}

/// The last JSON line of `ham watch <run> --json`, through the library, and the number of the `Outside` row of the card that line mode
/// builds for the same run (`pull::card` printed by `final_card`), `None` without the row.
async fn watch_json(fake: &Fake, run: &str, label: &str) -> (Value, Option<u64>) {
    // The guard removes the download folder when the watch is done (issue 1415).
    let dir = support::scratch(label);
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: Some(dir.clone()),
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let outcome = watch(&api(fake), run, &opts, &mut out, &mut err)
        .await
        .unwrap();
    let last =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().last().unwrap()).unwrap();
    let card = ham_core::render::final_card(
        &outcome.view,
        &ham::pull::card(outcome.detail.as_ref(), outcome.pulled.as_ref()),
    );
    (last, outside_row(&card))
}

/// The number of the card's `Outside` row.
fn outside_row(card: &str) -> Option<u64> {
    card.lines()
        .find_map(|l| l.strip_prefix(ham_core::render::OUTSIDE_LABEL))
        .map(|rest| {
            rest.split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("the Outside row starts with its number: {rest}"))
        })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864n7_watch_json_carries_outside_prompts_and_the_card_shows_the_same_number() {
    let fake = Fake::start().await;
    let run = finished_run(&fake, "outside watch", true, Some(ANSWERED)).await;
    let (last, row) = watch_json(&fake, &run, "i864n7-watch-outside").await;
    assert_eq!(
        last["tokens"], TOTAL,
        "TRIGGER PRESENT: the run has usage: {last}"
    );
    assert_eq!(row, Some(OUTSIDE), "the card shows the Outside row");
    assert_eq!(
        last.get("outsidePrompts"),
        Some(&json!(OUTSIDE)),
        "the last line of ham watch --json carries outsidePrompts {OUTSIDE}: {last}"
    );
    assert_eq!(last.get("outsidePrompts").and_then(Value::as_u64), row);
}

/// The member exists exactly when the card shows the row: no `answeredTokens`, nothing outside, a difference that is the whole total
/// (`answeredTokens` 0), a number above the total, and a run without usage give neither the row nor the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864n7_watch_json_has_no_outside_prompts_where_the_card_has_no_row() {
    let fake = Fake::start().await;
    let cases: [(&str, bool, Option<u64>); 5] = [
        ("no answered", true, None),
        ("all answered", true, Some(TOTAL)),
        ("none answered", true, Some(0)),
        ("above total", true, Some(TOTAL + 1)),
        ("no usage", false, Some(ANSWERED)),
    ];
    for (i, (name, usage, answered)) in cases.into_iter().enumerate() {
        let run = finished_run(&fake, name, usage, answered).await;
        let (last, row) = watch_json(&fake, &run, &format!("i864n7-watch-absent-{i}")).await;
        assert_eq!(
            last.get("tokens").is_some(),
            usage,
            "TRIGGER PRESENT: {name}: tokens only with usage: {last}"
        );
        assert_eq!(row, None, "{name}: the card has no Outside row");
        assert!(
            last.get("outsidePrompts").is_none(),
            "{name}: no outsidePrompts member, never 0 or null: {last}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864n7_pull_json_carries_outside_prompts_as_the_pull_card_shows_it() {
    let fake = Fake::start().await;
    let run = finished_run(&fake, "outside pull", true, Some(ANSWERED)).await;
    let h = home(&fake, "i864n7-pull");
    let o = ham(&h, &["pull", &run, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(
        v["tokens"], TOTAL,
        "TRIGGER PRESENT: the run has usage: {v}"
    );
    assert_eq!(
        v.get("outsidePrompts"),
        Some(&json!(OUTSIDE)),
        "ham pull --json carries outsidePrompts {OUTSIDE}: {v}"
    );
    // The card `ham pull` prints for the same run shows the same number.
    let o = ham(&h, &["pull", &run]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        outside_row(&text(&o.stdout)),
        v.get("outsidePrompts").and_then(Value::as_u64),
        "{}",
        text(&o.stdout)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864n7_pull_json_has_no_outside_prompts_where_the_card_has_no_row() {
    let fake = Fake::start().await;
    let h = home(&fake, "i864n7-pull-absent");
    let cases: [(&str, bool, Option<u64>); 4] = [
        ("pull no answered", true, None),
        ("pull all answered", true, Some(TOTAL)),
        ("pull none answered", true, Some(0)),
        ("pull no usage", false, Some(ANSWERED)),
    ];
    for (name, usage, answered) in cases {
        let run = finished_run(&fake, name, usage, answered).await;
        let o = ham(&h, &["pull", &run, "--json"]).await;
        assert_eq!(o.status.code(), Some(0), "{name}: {}", text(&o.stderr));
        let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
        assert_eq!(
            v.get("tokens").is_some(),
            usage,
            "TRIGGER PRESENT: {name}: tokens only with usage: {v}"
        );
        assert!(
            v.get("outsidePrompts").is_none(),
            "{name}: no outsidePrompts member, never 0 or null: {v}"
        );
        let o = ham(&h, &["pull", &run]).await;
        assert_eq!(o.status.code(), Some(0), "{name}: {}", text(&o.stderr));
        assert_eq!(
            outside_row(&text(&o.stdout)),
            None,
            "{name}: {}",
            text(&o.stdout)
        );
    }
}

// ---- the binary -----------------------------------------------------------------------------------------------------------

struct Home {
    root: support::Scratch,
    downloads: PathBuf,
}

fn home(fake: &Fake, label: &str) -> Home {
    let root = support::scratch(label);
    let h = Home {
        downloads: root.join("downloads"),
        root,
    };
    std::fs::create_dir_all(&h.downloads).unwrap();
    std::fs::create_dir_all(h.root.join("config/ham")).unwrap();
    std::fs::write(
        h.root.join("config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = h.root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::write(
        h.root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(h.root.join("aws-credentials"), "").unwrap();
    h
}

async fn ham(h: &Home, args: &[&str]) -> Output {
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
        .env("HOME", &h.root)
        .env("XDG_CONFIG_HOME", h.root.join("config"))
        .env("XDG_STATE_HOME", h.root.join("state"))
        .env("XDG_CACHE_HOME", h.root.join("cache"))
        .env("HAMH_DOWNLOAD_DIR", &h.downloads)
        .env("AWS_CONFIG_FILE", h.root.join("aws-config"))
        .env(
            "AWS_SHARED_CREDENTIALS_FILE",
            h.root.join("aws-credentials"),
        )
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .expect("the command did not return within 90 s")
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The user guide names the member where it lists the JSON members of `ham watch --json` (the line that names `exitCode`), where it says
/// what `ham pull --json` writes (the line that names `usdHigh`), and in the card's `Outside` row. It pins the member's name only, not the
/// wording around it.
#[test]
fn i864n7_the_guide_names_outside_prompts_where_it_lists_the_json_members() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    // The paragraph on `--json` output: the block of lines, between blank lines, that holds the member list of the last watch line.
    let paragraphs: Vec<Vec<&str>> = guide.split("\n\n").map(|p| p.lines().collect()).collect();
    fn is_members(l: &str) -> bool {
        l.contains("`exitCode`") && l.contains("`download`") && l.contains("`tokens`")
    }
    let json: Vec<&Vec<&str>> = paragraphs
        .iter()
        .filter(|p| p.iter().any(|l| is_members(l)))
        .collect();
    assert_eq!(
        json.len(),
        1,
        "one paragraph lists the members of the last watch line"
    );
    let watch = json[0].iter().find(|l| is_members(l)).unwrap().to_string();
    let pull: Vec<&&str> = json[0]
        .iter()
        .filter(|l| l.contains("`ham pull --json`"))
        .collect();
    assert_eq!(
        pull.len(),
        1,
        "one line of that paragraph says what ham pull --json writes: {pull:?}"
    );
    let pull = pull[0].to_string();
    let rows: Vec<&str> = guide
        .lines()
        .filter(|l| l.starts_with("| Outside |"))
        .collect();
    assert_eq!(rows.len(), 1, "one Outside row");
    let row = rows[0].to_string();
    for (what, line) in [
        ("watch members", &watch),
        ("pull members", &pull),
        ("Outside row", &row),
    ] {
        assert!(line.contains("`outsidePrompts`"), "{what}: {line}");
    }
}
