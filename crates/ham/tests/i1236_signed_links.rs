//! Issue 1236: `ui.signed_links` off (in `config.toml`, or `HAMH_NO_SIGNED_LINKS` alone) keeps the signed query of the zip's download link
//! out of what `ham pull`, `ham pull --json` and `ham watch` without a terminal print: the Link row and the JSON `url` carry the link
//! without its query, standard output and standard error hold no `X-Amz-`, the zip is still downloaded and checked, and one line on
//! standard error names `ham link <runId>`, which still prints the whole link. With the key unset the whole link prints as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, assert_no_secrets, ham_env, home, new_run, text};
use serde_json::Value;
use std::process::Output;
use support::Fake;

/// How the setting is switched off in a test.
#[derive(Clone, Copy, Debug)]
enum Off {
    /// `[ui] signed_links = false` in `config.toml`.
    File,
    /// `HAMH_NO_SIGNED_LINKS=1` and nothing in the file.
    Variable,
}

/// A home whose `config.toml` holds `[ui] signed_links = false` when `off` is [`Off::File`].
fn home_for(fake: &Fake, label: &str, off: Option<Off>) -> Home {
    let h = home(fake, label);
    if matches!(off, Some(Off::File)) {
        let path = h.config.join("ham/config.toml");
        let plain = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            format!("configVersion = 1\n{plain}\n[ui]\nsigned_links = false\n"),
        )
        .unwrap();
    }
    h
}

async fn run_ham(h: &Home, args: &[&str], off: Option<Off>) -> Output {
    let vars: &[(&str, &str)] = if matches!(off, Some(Off::Variable)) {
        &[("HAMH_NO_SIGNED_LINKS", "1")]
    } else {
        &[]
    };
    ham_env(h, args, vars).await
}

/// A finished run with a zip, and a fresh home for it.
async fn finished(fake: &Fake, label: &str, off: Option<Off>) -> (String, Home) {
    let run = new_run(fake, label).await;
    fake.mem.complete_run(&run, true);
    (run, home_for(fake, label, off))
}

/// The zips in the download directory of `h`.
fn zips(h: &Home) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(&h.downloads)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "zip"))
        .collect()
}

/// The URL of the card's `Link` row.
fn link_row(out: &str) -> String {
    out.lines()
        .find(|l| l.starts_with("Link "))
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or_else(|| panic!("no Link row:\n{out}"))
        .to_string()
}

/// What every command with the setting off shows: exit 0, no signed part in either stream, the notice once on standard error.
fn assert_cut(o: &Output, run: &str, what: &str) {
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{what}: {out}\n{err}");
    for (name, stream) in [("stdout", &out), ("stderr", &err)] {
        assert!(
            !stream.contains("X-Amz-") && !stream.contains("Signature="),
            "{what}: the {name} holds a signed part:\n{stream}"
        );
    }
    let notice = format!("ham link {run}");
    assert_eq!(
        err.matches(&notice).count(),
        1,
        "{what}: one notice names {notice:?}:\n{err}"
    );
    assert_no_secrets(o);
}

/// `ham link <runId>` prints the whole link whatever the setting.
async fn assert_link_whole(h: &Home, run: &str, off: Option<Off>) {
    let o = run_ham(h, &["link", run], off).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}\n{}", text(&o.stderr));
    assert!(
        out.contains("/objects/runs/") && out.contains('?') && out.contains("X-Amz-Signature="),
        "ham link prints the whole link: {out}"
    );
}

async fn pull_line_off(off: Off, label: &str) {
    let fake = Fake::start().await;
    let (run, h) = finished(&fake, label, Some(off)).await;
    let o = run_ham(&h, &["pull", &run], Some(off)).await;
    assert_cut(&o, &run, "ham pull");
    let out = text(&o.stdout);
    let link = link_row(&out);
    assert!(!link.contains('?'), "the Link row holds no query: {link}");
    assert!(link.contains("/objects/runs/"), "{link}");
    assert!(out.contains("(expires 20"), "the expiry stays: {out}");
    assert_eq!(zips(&h).len(), 1, "the zip is downloaded: {out}");
    assert_link_whole(&h, &run, Some(off)).await;
}

async fn pull_json_off(off: Off, label: &str) {
    let fake = Fake::start().await;
    let (run, h) = finished(&fake, label, Some(off)).await;
    let o = run_ham(&h, &["pull", &run, "--json"], Some(off)).await;
    assert_cut(&o, &run, "ham pull --json");
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    let url = v["url"].as_str().unwrap();
    assert!(!url.contains('?'), "url holds no query: {url}");
    assert!(url.contains("/objects/runs/"), "{url}");
    assert!(v["expiresAt"].is_string(), "{v}");
    assert_eq!(v["sha256"].as_str().unwrap().len(), 64, "{v}");
    let path = std::path::PathBuf::from(v["path"].as_str().unwrap());
    assert!(path.is_file(), "the zip is downloaded: {v}");
    assert_link_whole(&h, &run, Some(off)).await;
}

async fn watch_line_off(off: Off, label: &str) {
    let fake = Fake::start().await;
    let (run, h) = finished(&fake, label, Some(off)).await;
    let o = run_ham(&h, &["watch", &run], Some(off)).await;
    assert_cut(&o, &run, "ham watch");
    let out = text(&o.stdout);
    let link = link_row(&out);
    assert!(!link.contains('?'), "the Link row holds no query: {link}");
    assert!(link.contains("/objects/runs/"), "{link}");
    assert!(out.contains("(expires 20"), "the expiry stays: {out}");
    assert_eq!(zips(&h).len(), 1, "the zip is downloaded: {out}");
    assert_link_whole(&h, &run, Some(off)).await;
}

async fn watch_json_off(off: Off, label: &str) {
    let fake = Fake::start().await;
    let (run, h) = finished(&fake, label, Some(off)).await;
    let o = run_ham(&h, &["watch", &run, "--json"], Some(off)).await;
    assert_cut(&o, &run, "ham watch --json");
    let last: Value = serde_json::from_str(text(&o.stdout).lines().last().unwrap()).unwrap();
    let url = last["download"]["url"].as_str().unwrap();
    assert!(!url.contains('?'), "download.url holds no query: {url}");
    assert!(url.contains("/objects/runs/"), "{url}");
    let path = std::path::PathBuf::from(last["download"]["path"].as_str().unwrap());
    assert!(path.is_file(), "the zip is downloaded: {last}");
    assert_link_whole(&h, &run, Some(off)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_pull_with_the_key_off_prints_the_link_without_its_signed_query() {
    pull_line_off(Off::File, "i1236-pull-file").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_pull_with_only_the_variable_prints_the_link_without_its_signed_query() {
    pull_line_off(Off::Variable, "i1236-pull-var").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_pull_json_with_the_key_off_carries_the_url_without_its_signed_query() {
    pull_json_off(Off::File, "i1236-pulljson-file").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_pull_json_with_only_the_variable_carries_the_url_without_its_signed_query() {
    pull_json_off(Off::Variable, "i1236-pulljson-var").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_watch_lines_with_the_key_off_print_the_link_without_its_signed_query() {
    watch_line_off(Off::File, "i1236-watch-file").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_watch_lines_with_only_the_variable_print_the_link_without_its_signed_query() {
    watch_line_off(Off::Variable, "i1236-watch-var").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_watch_json_with_the_key_off_carries_the_url_without_its_signed_query() {
    watch_json_off(Off::File, "i1236-watchjson-file").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_watch_json_with_only_the_variable_carries_the_url_without_its_signed_query() {
    watch_json_off(Off::Variable, "i1236-watchjson-var").await;
}

/// The control: with the key unset (and the variable at a value that does not switch it off) every output prints the whole link and no
/// notice, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_with_the_key_unset_every_output_prints_the_whole_link() {
    let fake = Fake::start().await;
    let (run, h) = finished(&fake, "i1236-unset", None).await;
    for vars in [&[][..], &[("HAMH_NO_SIGNED_LINKS", "0")][..]] {
        let pull = ham_env(&h, &["pull", &run], vars).await;
        assert_eq!(pull.status.code(), Some(0), "{}", text(&pull.stderr));
        let link = link_row(&text(&pull.stdout));
        assert!(
            link.contains('?') && link.contains("X-Amz-Signature="),
            "{link}"
        );

        let json = ham_env(&h, &["pull", &run, "--json"], vars).await;
        let v: Value = serde_json::from_str(text(&json.stdout).trim()).unwrap();
        assert!(
            v["url"].as_str().unwrap().contains("X-Amz-Expires=900"),
            "{v}"
        );

        let watch = ham_env(&h, &["watch", &run], vars).await;
        assert_eq!(watch.status.code(), Some(0), "{}", text(&watch.stderr));
        let link = link_row(&text(&watch.stdout));
        assert!(link.contains("X-Amz-Signature="), "{link}");

        let wj = ham_env(&h, &["watch", &run, "--json"], vars).await;
        let last: Value = serde_json::from_str(text(&wj.stdout).lines().last().unwrap()).unwrap();
        assert!(
            last["download"]["url"]
                .as_str()
                .unwrap()
                .contains("X-Amz-Signature="),
            "{last}"
        );
        for o in [&pull, &json, &watch, &wj] {
            assert!(
                !text(&o.stderr).contains(&format!("ham link {run}")),
                "no notice while the key is on: {}",
                text(&o.stderr)
            );
        }
    }
    assert_link_whole(&h, &run, None).await;
}

/// `ham config` names the variable as the layer only while it switches the links off.
#[test]
fn i1236_ham_config_names_the_variable_only_while_it_switches_the_links_off() {
    use ham::config_cmd::effective;
    use ham_core::config::Config;
    use ham_core::request::Origin;
    use ham_core::settings::Key;
    let key = Key::lookup("ui.signed_links").expect("the registry knows ui.signed_links");
    let cfg = Config::default();
    let off = |name: &str| (name == "HAMH_NO_SIGNED_LINKS").then(|| "1".to_string());
    let e = effective(&cfg, &off, key);
    assert_eq!(e.value, "false");
    assert_eq!(e.origin, Origin::Env("HAMH_NO_SIGNED_LINKS"));
    let zero = |name: &str| (name == "HAMH_NO_SIGNED_LINKS").then(|| "0".to_string());
    let e = effective(&cfg, &zero, key);
    assert_eq!(e.value, "on");
    assert_eq!(e.origin, Origin::Default);
}

/// A start that follows its run in lines (`follow_run`, the same path `ham continue` takes) prints the end of the run the same way: with
/// only the variable set, the JSON `download.url` holds no query, no stream holds a signed part and the notice names `ham link`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1236_a_start_that_follows_its_run_leaves_the_signed_query_out() {
    let fake = Fake::start_with(true).await;
    let h = home_for(&fake, "i1236-start-var", Some(Off::Variable));
    let o = run_ham(
        &h,
        &[
            "Add a percent_change(a, b) function with tests",
            "--s3-only",
            "--direct",
            "--no-rules",
            "--json",
        ],
        Some(Off::Variable),
    )
    .await;
    let lines: Vec<Value> = text(&o.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let run = lines[0]["runId"].as_str().unwrap().to_string();
    assert_cut(&o, &run, "a start with --json");
    let last = lines.last().unwrap();
    let url = last["download"]["url"].as_str().unwrap();
    assert!(
        !url.contains('?') && url.contains("/objects/runs/"),
        "{url}"
    );
    let path = std::path::PathBuf::from(last["download"]["path"].as_str().unwrap());
    assert!(path.is_file(), "the zip is downloaded: {last}");
}
