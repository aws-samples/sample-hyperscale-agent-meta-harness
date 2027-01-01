//! Issue 135: `ham models --server` shows each model's routes with their profile kind, their Region and whether each has a smoke record,
//! from the stage's answer to `GET /v1/direct/models`, and names what that answer lacks. `--json` carries the same as `routes` and `routesGap`
//! beside the list it always printed. The stage here is the local `/v1` API; two tests serve a list with a row moved to another Region.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::models::{ModelList, builtin_catalog};
use ham_core::route_list::{ROUTES_GAP, profile_kind};
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::sync::Arc;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const SOL: &str = "us.openai.gpt-6.1-sol";

async fn stage(list: Option<&ModelList>) -> Arc<Fake> {
    let fake = Fake::start_with(true).await;
    *fake.faults.models_answer.lock().unwrap() = list.map(|l| serde_json::to_string(l).unwrap());
    fake
}

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> support::Scratch {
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
    root
}

async fn ham(root: &PathBuf, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", root)
        .env("HOME", root)
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(Stdio::null());
    cmd.output().await.unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// The lines of the Routes block: from its heading to the first blank line.
fn routes_rows(text: &str) -> Vec<&str> {
    text.lines()
        .skip_while(|l| !l.starts_with("Routes"))
        .skip(1)
        .take_while(|l| !l.is_empty())
        .collect()
}

/// The stage's list with GPT-6.1 Sol moved to us-west-2 and without its smoke record.
fn moved() -> ModelList {
    let mut list = builtin_catalog().list();
    for row in list.models.iter_mut().filter(|r| r.id == SOL) {
        row.region = "us-west-2".into();
        row.selectable = false;
    }
    list.models.iter_mut().for_each(|m| m.more_regions.clear());
    list
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i135_models_server_lists_each_models_route_with_its_kind_region_and_smoke_record() {
    let fake = stage(None).await;
    let root = home(&fake, "i135-routes");
    let o = ham(&root, &["models", "--server"]).await;
    let text = out(&o);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let list = builtin_catalog().list();
    let rows = routes_rows(&text);
    // A row of the list is a route in each of its Regions (issue 1502).
    let routes = list
        .models
        .iter()
        .flat_map(|m| m.regions().map(move |r| (m, r.0)));
    let routes: Vec<_> = routes.collect();
    assert_eq!(rows.len(), routes.len(), "one row per route:\n{text}");
    for (row, (m, region)) in rows.iter().zip(routes) {
        assert!(
            row.contains(m.id.as_str())
                && row.contains(region)
                && row.contains(&profile_kind(&m.id))
                && row.contains("smoke record"),
            "{row}"
        );
    }
    assert!(text.contains(ROUTES_GAP), "the gap is named:\n{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i135_models_server_shows_the_region_the_stage_serves_and_a_route_without_a_smoke_record() {
    let fake = stage(Some(&moved())).await;
    let root = home(&fake, "i135-routes-moved");
    let o = ham(&root, &["models", "--server"]).await;
    let text = out(&o);
    let sol: Vec<&str> = routes_rows(&text)
        .into_iter()
        .filter(|l| l.contains(SOL))
        .collect();
    assert!(!sol.is_empty(), "{text}");
    for row in sol {
        assert!(
            row.contains("us-west-2") && row.contains("no smoke record"),
            "{row}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i135_models_server_json_carries_the_routes_and_the_gap_beside_the_list() {
    let fake = stage(Some(&moved())).await;
    let root = home(&fake, "i135-routes-json");
    let o = ham(&root, &["models", "--server", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let text = out(&o);
    assert_eq!(text.trim().lines().count(), 1, "one JSON document: {text}");
    let v: Value = serde_json::from_str(text.trim()).unwrap();
    let list = moved();
    assert_eq!(v["models"].as_array().unwrap().len(), list.models.len());
    let routes = v["routes"].as_array().expect("a routes member");
    assert_eq!(routes.len(), list.models.len());
    for (r, m) in routes.iter().zip(&list.models) {
        assert_eq!(r["id"], m.id.as_str(), "the stage's order");
        assert_eq!(r["region"], m.region.as_str());
        assert_eq!(r["profile"], profile_kind(&m.id).as_str());
        assert_eq!(r["smokeRecord"], m.selectable);
    }
    assert_eq!(v["routesGap"], ROUTES_GAP);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i135_plain_models_lists_no_routes_block() {
    let fake = stage(None).await;
    let root = home(&fake, "i135-routes-local");
    let o = ham(&root, &["models"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(routes_rows(&out(&o)).is_empty(), "{}", out(&o));
}
