//! The router and the command runner at the cli layer: every subcommand typed in the chat box goes
//! through the router (`ham_core::router`) to the parser the shell uses, and runs in-process through `ham::cli::run_captured`, which
//! returns the text it wrote as data. The shell form is the compiled binary against the same stand-in `/v1` API (the real control-api
//! handler over an in-memory store). Their text is compared after the stated normalization: the home directory and the run id are
//! masked, and so is the clock of a presigned link (the second it was made in and the time it expires, `mask_clock`), because the
//! two sides are two calls; a download link keeps its URL out of the panel; doctor compares check names and levels. The answer of
//! a cancel has a comparison of its own (`same_cancel`): the two sides cancel two runs, so the second in which the service
//! recorded the cancel is not compared between them; each side is checked against the stand-in's record of its own run, which it
//! names once on standard output and never on standard error (`names_its_own_record`). The cancel test forces a second boundary
//! between its two calls, so every run compares two texts that name two seconds. The other
//! comparisons carry no clock of a call besides the presigned link's: `/runs` shows the creation time of one run on both sides.
//!
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::clonefix;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use clonefix::{build, git_in};
use ham::api::Api;
use ham::cli::{ExecContext, run_captured};
use ham::https::HttpsPlane;
use ham::output::{CmdOutput, Stream};
use ham::sigv4::Signer;
use ham_core::config::{Config, parse_config};
use ham_core::router::{
    CONFIRM_DELAY_MS, ConfirmKey, ConfirmStep, Confirmation, RouteContext, RouteOutcome, route,
};
use home::{Home, ham, home, new_run, text};
use serde_json::json;
use std::sync::Arc;
use support::{Fake, REGION, creds};

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
}

/// One home directory with its config, as the compiled binary sees it and as the in-process runner is given it.
struct Side {
    h: Home,
    cfg: Config,
}

fn side(fake: &Fake, label: &str) -> Side {
    let h = home(fake, label);
    let cfg =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    Side { h, cfg }
}

/// What a command printed and how it ended.
#[derive(Debug)]
struct Printed {
    code: i32,
    out: String,
    err: String,
}

async fn shell(s: &Side, args: &[&str]) -> Printed {
    let o = ham(&s.h, args).await;
    Printed {
        code: o.status.code().unwrap(),
        out: text(&o.stdout),
        err: text(&o.stderr),
    }
}

fn ctx_for(run: &str) -> RouteContext {
    RouteContext {
        focused_run: Some(run.to_string()),
        tainted: false,
    }
}

/// The in-process run of an invocation, as the chat box runs it once the command may run.
async fn exec(
    fake: &Fake,
    s: &Side,
    invocation: &ham_core::command::Invocation,
) -> (Printed, CmdOutput) {
    let api = api(fake);
    let (config, root, downloads) = (
        s.h.config.display().to_string(),
        s.h.root.display().to_string(),
        s.h.downloads.display().to_string(),
    );
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(root.clone()),
        "HAMH_DOWNLOAD_DIR" => Some(downloads.clone()),
        _ => None,
    };
    let out = run_captured(
        invocation,
        &ExecContext {
            api: &api,
            cfg: &s.cfg,
            downloads: &s.h.downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    (
        Printed {
            code: out.code,
            out: out.stdout_text(),
            err: out.stderr_text(),
        },
        out,
    )
}

/// A typed line: the router must read it as a command that may run at once.
async fn panel_full(fake: &Fake, s: &Side, line: &str, ctx: &RouteContext) -> (Printed, CmdOutput) {
    let invocation = match route(line, ctx) {
        RouteOutcome::Command { invocation, .. } => invocation,
        other => panic!("{line}: {other:?}"),
    };
    exec(fake, s, &invocation).await
}

async fn panel(fake: &Fake, s: &Side, line: &str, ctx: &RouteContext) -> Printed {
    panel_full(fake, s, line, ctx).await.0
}

/// The normalization of plan 5.2: each side's home directory and every run id are masked.
fn norm(t: &str, sides: &[&Side], runs: &[&str]) -> String {
    let mut t = t.to_string();
    for s in sides {
        t = t.replace(&s.h.root.display().to_string(), "<HOME>");
    }
    for r in runs {
        t = t.replace(r, "<RUN>");
    }
    mask_clock(&t)
}

/// A presigned link carries the second it was made in (`X-Amz-Date=20261016T235027Z`) and the time it expires (`(expires 2026-10-17T00:05:27Z)`).
/// The shell side and the panel side are two calls, so a second can pass between them: the clock in the link is masked.
fn mask_clock(t: &str) -> String {
    const KEYS: [(&str, usize); 2] = [("X-Amz-Date=", 16), ("(expires ", 20)];
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some((at, key, len)) = KEYS
        .iter()
        .filter_map(|(k, n)| rest.find(k).map(|at| (at, *k, *n)))
        .min_by_key(|(at, _, _)| *at)
    {
        let end = at + key.len();
        out.push_str(&rest[..end]);
        out.push_str("<TIME>");
        let skip: usize = rest[end..].chars().take(len).map(char::len_utf8).sum();
        rest = &rest[end + skip..];
    }
    out.push_str(rest);
    out
}

#[test]
fn the_clock_in_a_presigned_link_is_masked_and_nothing_else() {
    let a = "Link  http://h/z?X-Amz-Date=20261016T235027Z&X-Amz-Expires=900&X-Amz-Signature=fake (expires 2026-10-17T00:05:27Z)";
    let b = "Link  http://h/z?X-Amz-Date=20261016T235028Z&X-Amz-Expires=900&X-Amz-Signature=fake (expires 2026-10-17T00:05:28Z)";
    assert_ne!(a, b);
    assert_eq!(mask_clock(a), mask_clock(b));
    assert_eq!(
        mask_clock(a),
        "Link  http://h/z?X-Amz-Date=<TIME>&X-Amz-Expires=900&X-Amz-Signature=fake (expires <TIME>)"
    );
    assert_eq!(mask_clock("no clock here"), "no clock here");
    // A different link stays different.
    assert_ne!(
        mask_clock("a?X-Amz-Date=20261016T235027Z&n=1"),
        mask_clock("a?X-Amz-Date=20261016T235027Z&n=2")
    );
}

fn same(what: &str, sh: &Printed, pn: &Printed, sides: &[&Side], runs: &[&str]) {
    assert_eq!(
        sh.code, pn.code,
        "{what}: exit code\nshell stderr: {}\npanel stderr: {}",
        sh.err, pn.err
    );
    assert_eq!(
        norm(&sh.out, sides, runs),
        norm(&pn.out, sides, runs),
        "{what}: standard output"
    );
    assert_eq!(
        norm(&sh.err, sides, runs),
        norm(&pn.err, sides, runs),
        "{what}: standard error"
    );
}

/// `same` for a command whose standard output is JSON by its contract (it carries `--json`), issue 1485: standard output is compared
/// as a parsed value after `norm`, as member order is no part of any `--json` contract; the exit code and standard error are compared
/// as `same` compares them.
fn same_json(what: &str, sh: &Printed, pn: &Printed, sides: &[&Side], runs: &[&str]) {
    assert_eq!(
        sh.code, pn.code,
        "{what}: exit code\nshell stderr: {}\npanel stderr: {}",
        sh.err, pn.err
    );
    support::assert_same_json_doc(
        &norm(&pn.out, sides, runs),
        &norm(&sh.out, sides, runs),
        &format!("{what}: standard output"),
    );
    assert_eq!(
        norm(&sh.err, sides, runs),
        norm(&pn.err, sides, runs),
        "{what}: standard error"
    );
}

/// Whether a case of the read-only table prints JSON on standard output.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Out {
    Text,
    Json,
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Read-only commands: the panel text is the shell text.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_commands_print_the_same_text_in_the_panel_as_in_the_shell() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-readonly").await;
    let (sh, pn) = (side(&fake, "ro-shell"), side(&fake, "ro-panel"));
    let ctx = ctx_for(&run);
    let sides = [&sh, &pn];
    for (typed, argv, out) in [
        ("/runs", vec!["runs"], Out::Text),
        ("ham runs --json", vec!["runs", "--json"], Out::Json),
        ("/runs --probes", vec!["runs", "--probes"], Out::Text),
        ("/models", vec!["models"], Out::Text),
        ("/models --json", vec!["models", "--json"], Out::Json),
        ("/models --server", vec!["models", "--server"], Out::Text),
        (
            "ham models --server --json",
            vec!["models", "--server", "--json"],
            Out::Json,
        ),
        ("/config", vec!["config"], Out::Text),
        ("/config --json", vec!["config", "--json"], Out::Json),
        (
            "/config get region",
            vec!["config", "get", "region"],
            Out::Text,
        ),
        (
            "/config get nosuchkey",
            vec!["config", "get", "nosuchkey"],
            Out::Text,
        ),
        (
            "/config get default_model",
            vec!["config", "get", "default_model"],
            Out::Text,
        ),
        // No rules directory yet: the same refusal in both.
        ("/rules show", vec!["rules", "show"], Out::Text),
        // The focused run is the default run id; the shell is given it.
        ("/pr", vec!["pr", run.as_str()], Out::Text),
        ("/pr --json", vec!["pr", run.as_str(), "--json"], Out::Json),
        ("ham pr", vec!["pr", run.as_str()], Out::Text),
    ] {
        // A case is JSON by its command's contract: it carries `--json`.
        assert_eq!(out == Out::Json, argv.contains(&"--json"), "{typed}");
        let s = shell(&sh, &argv).await;
        let p = panel(&fake, &pn, typed, &ctx).await;
        match out {
            Out::Json => same_json(typed, &s, &p, &sides, &[&run]),
            Out::Text => same(typed, &s, &p, &sides, &[&run]),
        }
    }
    // A command that failed said why, on standard error, in both.
    let o = panel(&fake, &pn, "/config get nosuchkey", &ctx).await;
    assert_eq!(o.code, 1);
    assert!(o.err.starts_with("ham: "), "{o:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_in_the_panel_has_the_same_checks_and_levels_as_in_the_shell() {
    let fake = Fake::start().await;
    let (sh, pn) = (side(&fake, "doc-shell"), side(&fake, "doc-panel"));
    let s = shell(&sh, &["doctor"]).await;
    let p = panel(&fake, &pn, "/doctor", &ctx_for("x")).await;
    // Compared: the level and the name of every check (the details carry ages and times).
    let shape = |t: &str| -> Vec<String> {
        t.lines()
            .filter(|l| !l.starts_with(' '))
            .map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
            .collect()
    };
    assert_eq!(s.code, p.code, "{s:?} {p:?}");
    assert_eq!(shape(&s.out), shape(&p.out), "{}\n---\n{}", s.out, p.out);
    assert!(
        shape(&p.out)
            .iter()
            .any(|l| l.starts_with("PASS identity") && !l.is_empty()),
        "{}",
        p.out
    );
    // The JSON form is one object in both, with the same checks.
    let sj: serde_json::Value =
        serde_json::from_str(shell(&sh, &["doctor", "--json"]).await.out.trim()).unwrap();
    let pj: serde_json::Value = serde_json::from_str(
        panel(&fake, &pn, "ham doctor --json", &ctx_for("x"))
            .await
            .out
            .trim(),
    )
    .unwrap();
    let names = |v: &serde_json::Value| -> Vec<(String, String)> {
        v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["name"].as_str().unwrap().to_string(),
                    c["level"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    assert_eq!(names(&sj), names(&pj));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_in_the_panel_keeps_the_url_out_of_the_text_and_hands_it_over_separately() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-link").await;
    fake.mem.complete_run(&run, true);
    let (sh, pn) = (side(&fake, "link-shell"), side(&fake, "link-panel"));
    let s = shell(&sh, &["link", &run]).await;
    assert_eq!(s.code, 0, "{}", s.err);
    let shell_url = s.out.split(' ').next().unwrap().to_string();
    assert!(shell_url.contains("/objects/"), "{}", s.out);
    let (p, full) = panel_full(&fake, &pn, "/link", &ctx_for(&run)).await;
    assert_eq!(p.code, 0, "{}", p.err);
    // The panel names the expiry and the keys, and shows no URL, no query and no signature.
    assert!(
        p.out.starts_with("Download link ready, expires ") && p.out.contains("; u copies, o opens"),
        "{}",
        p.out
    );
    for needle in ["http", "://", "?", "X-Amz", "Signature", "/objects/"] {
        assert!(
            !p.out.contains(needle) && !p.err.contains(needle),
            "{needle}: {p:?}"
        );
        assert!(
            full.lines().iter().all(|l| !l.contains(needle)),
            "{needle} in the lines"
        );
    }
    assert!(full.chunks.iter().all(|c| c.stream == Stream::Out));
    // The link itself is carried apart, for the key press: the same object as the shell printed.
    let bearer = full.bearer.clone().expect("the link is handed over");
    assert_eq!(
        bearer.split('?').next(),
        shell_url.split('?').next(),
        "{bearer} vs {shell_url}"
    );
    // The JSON form of the panel shows the same text, not the URL.
    let (pj, fullj) = panel_full(&fake, &pn, "/link --json", &ctx_for(&run)).await;
    assert!(!pj.out.contains("http") && fullj.bearer.is_some(), "{pj:?}");
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Local writes.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_writes_do_the_same_in_the_panel_as_in_the_shell() {
    let fake = Fake::start().await;
    let (sh, pn) = (side(&fake, "lw-shell"), side(&fake, "lw-panel"));
    let sides = [&sh, &pn];
    let ctx = ctx_for("01ARZ3NDEKTSV4RRFFQ69G5FAV");
    // The rules files: the same text, and the same files on disk.
    let s = shell(&sh, &["rules", "init"]).await;
    let p = panel(&fake, &pn, "/rules init", &ctx).await;
    same("rules init", &s, &p, &sides, &[]);
    assert_eq!(s.code, 0, "{s:?}");
    let files = |side: &Side| -> Vec<(String, Vec<u8>)> {
        let mut v = Vec::new();
        for d in [side.h.config.join("ham/rules"), side.h.config.join("ham")] {
            for e in std::fs::read_dir(&d).unwrap() {
                let e = e.unwrap();
                if e.file_type().unwrap().is_file() && e.file_name() != "config.toml" {
                    v.push((
                        e.file_name().to_string_lossy().into_owned(),
                        std::fs::read(e.path()).unwrap(),
                    ));
                }
            }
        }
        v.sort();
        v
    };
    assert_eq!(files(&sh), files(&pn));
    // A second run keeps what is there, in both.
    let s = shell(&sh, &["rules", "init"]).await;
    let p = panel(&fake, &pn, "/rules init", &ctx).await;
    same("rules init again", &s, &p, &sides, &[]);
    let s = shell(&sh, &["rules", "show"]).await;
    let p = panel(&fake, &pn, "/rules show", &ctx).await;
    same("rules show", &s, &p, &sides, &[]);
    assert_eq!(s.code, 0, "{s:?}");
    // The config file: the same text and the same bytes.
    for (typed, argv) in [
        (
            "/config set default_model opus",
            vec!["config", "set", "default_model", "opus"],
        ),
        (
            "/config set default_repo cc:team-app",
            vec!["config", "set", "default_repo", "cc:team-app"],
        ),
        (
            "/config set default_model nosuchmodel",
            vec!["config", "set", "default_model", "nosuchmodel"],
        ),
        (
            "/config unset default_repo",
            vec!["config", "unset", "default_repo"],
        ),
    ] {
        let s = shell(&sh, &argv).await;
        let p = panel(&fake, &pn, typed, &ctx).await;
        same(typed, &s, &p, &sides, &[]);
        assert_eq!(
            std::fs::read(sh.h.config.join("ham/config.toml")).unwrap(),
            std::fs::read(pn.h.config.join("ham/config.toml")).unwrap(),
            "{typed}: the config files differ"
        );
    }
}

/// `t` with the query of every web link cut off: the form of the card that the panel shows (the signed query is a bearer capability).
fn without_link_query(t: &str) -> String {
    let body = t
        .lines()
        .map(|l| {
            l.split(' ')
                .map(|w| {
                    if w.starts_with("http://") || w.starts_with("https://") {
                        w.split('?').next().unwrap_or(w)
                    } else {
                        w
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    if t.ends_with('\n') {
        format!("{body}\n")
    } else {
        body
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pull_in_the_panel_keeps_the_signed_query_of_the_link_out_of_the_text_and_hands_the_link_over_apart()
 {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-pull-link").await;
    fake.mem.complete_run(&run, true);
    let (sh, pn) = (side(&fake, "pl-shell"), side(&fake, "pl-panel"));
    let s = shell(&sh, &["pull", &run]).await;
    assert_eq!(s.code, 0, "{s:?}");
    // The shell prints the whole link.
    assert!(
        s.out.contains("X-Amz-") || s.out.contains("Signature="),
        "the trigger: the shell's card holds a signed link: {}",
        s.out
    );
    let (p, full) = panel_full(&fake, &pn, "/pull", &ctx_for(&run)).await;
    assert_eq!(p.code, 0, "{p:?}");
    for needle in ["?", "X-Amz", "Signature"] {
        assert!(
            !p.out.contains(needle) && !p.err.contains(needle),
            "{needle}: {p:?}"
        );
        assert!(
            full.lines().iter().all(|l| !l.contains(needle)),
            "{needle} in the lines"
        );
    }
    // The panel is the shell's card with the signed query cut from the link: the same rows otherwise.
    assert_eq!(
        norm(&without_link_query(&s.out), &[&sh, &pn], &[&run]),
        norm(&p.out, &[&sh, &pn], &[&run])
    );
    // The whole link is carried apart, for the key press: the same object as the shell printed.
    let bearer = full.bearer.clone().expect("the link is handed over");
    let shell_url = s
        .out
        .lines()
        .find(|l| l.starts_with("Link"))
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap()
        .to_string();
    assert_eq!(bearer.split('?').next(), shell_url.split('?').next());
    assert!(bearer.contains('?'), "the bearer is the whole link");
    // The JSON form shows no link in the panel either.
    let (pj, fullj) = panel_full(&fake, &pn, "/pull --json", &ctx_for(&run)).await;
    assert!(
        !pj.out.contains("X-Amz") && !pj.out.contains("Signature") && fullj.bearer.is_some(),
        "{pj:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pull_in_the_panel_downloads_the_same_zip_and_prints_the_same_card() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-pull").await;
    fake.mem.complete_run(&run, true);
    let (sh, pn) = (side(&fake, "pull-shell"), side(&fake, "pull-panel"));
    let s = shell(&sh, &["pull", &run]).await;
    let p = panel(&fake, &pn, "/pull", &ctx_for(&run)).await;
    assert_eq!(s.code, 0, "{s:?}");
    // The panel's card names the link without its signed query.
    let s_cut = Printed {
        code: s.code,
        out: without_link_query(&s.out),
        err: s.err.clone(),
    };
    same("pull", &s_cut, &p, &[&sh, &pn], &[&run]);
    let zips = |side: &Side| -> Vec<(String, Vec<u8>)> {
        std::fs::read_dir(&side.h.downloads)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read(e.path()).unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(zips(&sh), zips(&pn));
    assert!(!zips(&pn).is_empty());
}

async fn delivered(fake: &Fake, label: &str) -> (String, clonefix::Fixture) {
    let run = new_run(fake, label).await;
    let fx = build(label, &run);
    fake.mem.inner.lock().unwrap().deliverable = Some(fx.zip_bytes());
    fake.mem.complete_run(&run, true);
    (run, fx)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clone_in_the_panel_makes_the_same_repository_and_prints_the_same_text() {
    let fake = Fake::start().await;
    let (run, fx) = delivered(&fake, "router-clone").await;
    let (sh, pn) = (side(&fake, "clone-shell"), side(&fake, "clone-panel"));
    let (dsh, dpn) = (sh.h.root.join("out"), pn.h.root.join("out"));
    let s = shell(&sh, &["clone", &run, &dsh.display().to_string()]).await;
    let p = panel(
        &fake,
        &pn,
        &format!("/clone {run} {}", dpn.display()),
        &ctx_for(&run),
    )
    .await;
    assert_eq!(s.code, 0, "{s:?}");
    same("clone", &s, &p, &[&sh, &pn], &[&run]);
    for d in [&dsh, &dpn] {
        assert_eq!(git_in(d, &["rev-parse", "HEAD"]).unwrap(), fx.head);
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Commands that change a run: the second Enter, then the same text.

/// What the chat box does with a command that has a preview: it shows the preview, ignores an Enter that comes too soon, and runs
/// the command on the second Enter. Returns the router's outcome and whether the command was run.
async fn through_the_box(
    fake: &Fake,
    s: &Side,
    line: &str,
    ctx: &RouteContext,
) -> (RouteOutcome, Option<Printed>) {
    let outcome = route(line, ctx);
    let Some(mut c) = Confirmation::new(&outcome, 10_000) else {
        return (outcome, None);
    };
    assert_eq!(
        c.press(ConfirmKey::Enter, 10_000 + 50),
        ConfirmStep::Waiting(ham_core::router::Wait::TooSoon)
    );
    let typed = c.expected().unwrap_or("").to_string();
    for ch in typed.chars() {
        c.press(ConfirmKey::Char(ch), 10_000 + CONFIRM_DELAY_MS);
    }
    assert_eq!(
        c.press(ConfirmKey::Enter, 10_000 + CONFIRM_DELAY_MS + 1),
        ConfirmStep::Run
    );
    let ran = exec(fake, s, c.invocation()).await.0;
    (outcome, Some(ran))
}

/// The second in which the stand-in recorded the cancel of `run`, as `ham cancel` prints it: `2026-11-16T07:05:22Z` as
/// `2026-11-16 07:05:22 UTC`.
fn recorded_second(fake: &Fake, run: &str) -> String {
    let at = fake.mem.inner.lock().unwrap().runs[run]
        .cancel_requested_at
        .clone()
        .expect("the stand-in recorded the cancel");
    format!("{} UTC", at.replace('T', " ").trim_end_matches('Z'))
}

/// Waits until the service's clock (the stand-in's, which is the clock of this process) is past the second in which it recorded the
/// cancel of `run`, so the next call is recorded in a later second. Gives up after five seconds.
async fn past_the_second_recorded_for(fake: &Fake, run: &str) {
    let at = fake.mem.inner.lock().unwrap().runs[run]
        .cancel_requested_at
        .clone()
        .expect("the stand-in recorded the cancel");
    let start = std::time::Instant::now();
    while control_api::ids::now_rfc3339() <= at {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "the clock did not pass {at}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// The words that stand before the second in which the service recorded a cancel: `The cancel is recorded (2026-11-16 07:05:22 UTC).`
const CANCEL_RECORD: &str = "The cancel is recorded (";

/// What one side printed for a cancel: it names the second `at` of its own run's record, once on standard output and never on
/// standard error.
fn names_its_own_record(printed: &Printed, at: &str) {
    assert!(
        printed.out.contains(&format!("{CANCEL_RECORD}{at}).")),
        "the text names the second the service recorded this cancel in ({at}): {printed:?}"
    );
    assert_eq!(
        printed.out.matches(CANCEL_RECORD).count(),
        1,
        "standard output names the record once: {printed:?}"
    );
    assert!(
        !printed.err.contains(CANCEL_RECORD),
        "standard error does not name the record: {printed:?}"
    );
}

/// `t` with the second of a cancel's record masked: the 23 characters after the first `CANCEL_RECORD`. A record that follows it
/// stays as it is.
fn mask_cancel_record(t: &str) -> String {
    let Some(at) = t.find(CANCEL_RECORD) else {
        return t.to_string();
    };
    let end = at + CANCEL_RECORD.len();
    let skip: usize = t[end..].chars().take(23).map(char::len_utf8).sum();
    format!("{}<TIME>{}", &t[..end], &t[end + skip..])
}

/// `same` for the answer of a cancel, and for nothing else. The shell cancels one run and the chat box another, in two calls, so a
/// second can pass between the service's two records: standard output is compared with the second of the record masked. The exit
/// code and standard error are compared as `same` compares them. The caller checks each side's second against the stand-in's
/// record of that side's run (`names_its_own_record`).
fn same_cancel(what: &str, sh: &Printed, pn: &Printed, sides: &[&Side], runs: &[&str]) {
    assert_eq!(
        sh.code, pn.code,
        "{what}: exit code\nshell stderr: {}\npanel stderr: {}",
        sh.err, pn.err
    );
    assert_eq!(
        mask_cancel_record(&norm(&sh.out, sides, runs)),
        mask_cancel_record(&norm(&pn.out, sides, runs)),
        "{what}: standard output"
    );
    assert_eq!(
        norm(&sh.err, sides, runs),
        norm(&pn.err, sides, runs),
        "{what}: standard error"
    );
}

/// The texts of two cancels that the service recorded in two neighbouring seconds: the shell's and the chat box's.
const CANCEL_AT_48: &str = "run r active\nThe cancel is recorded (2026-11-24 22:35:48 UTC). The run's session is asked to stop and the work so far is kept: the run delivers what exists.\n";
const CANCEL_AT_49: &str = "run r active\nThe cancel is recorded (2026-11-24 22:35:49 UTC). The run's session is asked to stop and the work so far is kept: the run delivers what exists.\n";
/// The second that `CANCEL_AT_48` names.
const AT_48: &str = "2026-11-24 22:35:48 UTC";

/// What a command printed, for the tests of the comparisons themselves.
fn printed(out: &str, err: &str) -> Printed {
    Printed {
        code: 0,
        out: out.to_string(),
        err: err.to_string(),
    }
}

#[test]
fn the_second_a_cancel_was_recorded_in_is_masked_and_nothing_else() {
    let (a, b) = (CANCEL_AT_48, CANCEL_AT_49);
    assert_ne!(a, b);
    assert_eq!(mask_cancel_record(a), mask_cancel_record(b));
    assert_eq!(
        mask_cancel_record(a),
        "run r active\nThe cancel is recorded (<TIME>). The run's session is asked to stop and the work so far is kept: the run delivers what exists.\n"
    );
    assert_eq!(mask_cancel_record("no record here"), "no record here");
    // Another sentence after the time stays different, and so does a time anywhere else.
    assert_ne!(
        mask_cancel_record(
            "The cancel is recorded (2026-11-24 22:35:48 UTC). The run is already delivering what exists."
        ),
        mask_cancel_record(
            "The cancel is recorded (2026-11-24 22:35:48 UTC). The run has no session that answers."
        )
    );
    assert_ne!(
        mask_cancel_record("saved 2026-11-24 22:35:48 UTC"),
        mask_cancel_record("saved 2026-11-24 22:35:49 UTC")
    );
    // One record is masked: the second of a record that follows it stays.
    assert_ne!(
        mask_cancel_record(&format!("{a}{a}")),
        mask_cancel_record(&format!("{a}{b}"))
    );
    // The mask of a link's clock, which every `same` applies, leaves the record as it is.
    assert_eq!(mask_clock(a), a);
    assert_ne!(mask_clock(a), mask_clock(b));
}

/// `same`, the comparison of every other command, compares the second of a cancel's record like every other character.
#[test]
#[should_panic(expected = "unit: standard output")]
fn same_compares_the_second_a_cancel_was_recorded_in() {
    let (sh, pn) = (printed(CANCEL_AT_48, ""), printed(CANCEL_AT_49, ""));
    same("unit", &sh, &pn, &[], &[]);
}

#[test]
fn same_cancel_takes_two_texts_that_differ_only_in_the_second_of_the_record() {
    let (sh, pn) = (printed(CANCEL_AT_48, ""), printed(CANCEL_AT_49, ""));
    same_cancel("unit", &sh, &pn, &[], &[]);
}

/// A record that follows the first one on standard output is compared in full.
#[test]
#[should_panic(expected = "unit: standard output")]
fn same_cancel_compares_a_second_record_on_standard_output() {
    let sh = printed(&format!("{CANCEL_AT_48}{CANCEL_AT_48}"), "");
    let pn = printed(&format!("{CANCEL_AT_48}{CANCEL_AT_49}"), "");
    same_cancel("unit", &sh, &pn, &[], &[]);
}

/// Standard error is compared in full.
#[test]
#[should_panic(expected = "unit: standard error")]
fn same_cancel_compares_a_record_on_standard_error() {
    let sh = printed(CANCEL_AT_48, CANCEL_AT_48);
    let pn = printed(CANCEL_AT_48, CANCEL_AT_49);
    same_cancel("unit", &sh, &pn, &[], &[]);
}

#[test]
fn a_side_that_names_its_own_record_once_on_standard_output_is_taken() {
    names_its_own_record(&printed(CANCEL_AT_48, ""), AT_48);
}

#[test]
#[should_panic(expected = "the text names the second the service recorded this cancel in")]
fn a_side_that_names_another_second_is_refused() {
    names_its_own_record(&printed(CANCEL_AT_49, ""), AT_48);
}

#[test]
#[should_panic(expected = "standard output names the record once")]
fn a_side_that_names_the_record_twice_is_refused() {
    let twice = format!("{CANCEL_AT_48}{CANCEL_AT_49}");
    names_its_own_record(&printed(&twice, ""), AT_48);
}

#[test]
#[should_panic(expected = "standard error does not name the record")]
fn a_side_that_names_the_record_on_standard_error_is_refused() {
    names_its_own_record(&printed(CANCEL_AT_48, CANCEL_AT_49), AT_48);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_asks_for_a_second_enter_and_then_prints_the_shell_text() {
    let fake = Fake::start().await;
    let (r_shell, r_panel) = (
        new_run(&fake, "router-cancel-a").await,
        new_run(&fake, "router-cancel-b").await,
    );
    for r in [&r_shell, &r_panel] {
        fake.mem.add_agent(r, "direct", "root", "running");
    }
    let (sh, pn) = (side(&fake, "cancel-shell"), side(&fake, "cancel-panel"));
    let before = fake.mem.seen().len();
    let ctx = ctx_for(&r_panel);
    // Typed: a preview that names the run, and nothing has reached the stand-in yet.
    let outcome = route("/cancel", &ctx);
    match &outcome {
        RouteOutcome::Command { preview, .. } => {
            assert!(preview.as_ref().unwrap().text.contains(&r_panel));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        fake.mem.seen().len(),
        before,
        "a preview sends nothing to the stand-in"
    );
    assert!(fake.mem.controls_of(&r_panel).is_empty());
    // The second Enter runs it. A second boundary is forced between the two calls, so every run compares two texts whose
    // records name two seconds.
    let s = shell(&sh, &["cancel", &r_shell]).await;
    past_the_second_recorded_for(&fake, &r_shell).await;
    let (_, p) = through_the_box(&fake, &pn, "/cancel", &ctx).await;
    let p = p.expect("the command ran after the second Enter");
    same_cancel("cancel", &s, &p, &[&sh, &pn], &[&r_shell, &r_panel]);
    // The two cancels are two calls on two runs, so `same_cancel` does not compare the second each was recorded in. Each side names
    // the second of its own run's record, once on standard output and never on standard error.
    let (at_shell, at_panel) = (
        recorded_second(&fake, &r_shell),
        recorded_second(&fake, &r_panel),
    );
    assert_ne!(
        at_shell, at_panel,
        "the second boundary between the two calls is forced, so the two cancels are recorded in two seconds"
    );
    // The boundary shows in the text: the comparison every other command uses tells the two apart.
    let sides = [&sh, &pn];
    let runs = [r_shell.as_str(), r_panel.as_str()];
    assert_ne!(
        norm(&s.out, &sides, &runs),
        norm(&p.out, &sides, &runs),
        "the two texts name two seconds"
    );
    for (printed, at) in [(&s, &at_shell), (&p, &at_panel)] {
        names_its_own_record(printed, at);
    }
    assert_eq!(s.code, 0, "{s:?}");
    assert_eq!(fake.mem.controls_of(&r_shell).len(), 1);
    assert_eq!(
        fake.mem.controls_of(&r_panel).len(),
        1,
        "exactly one cancel for the run"
    );
    // The same refusal when the run is finished.
    for r in [&r_shell, &r_panel] {
        fake.mem
            .inner
            .lock()
            .unwrap()
            .runs
            .get_mut(r)
            .unwrap()
            .status = harness_protocol::goal::GoalStatus::Complete;
    }
    let s = shell(&sh, &["cancel", &r_shell]).await;
    let (_, p) = through_the_box(&fake, &pn, "/cancel", &ctx).await;
    same(
        "cancel again",
        &s,
        &p.unwrap(),
        &[&sh, &pn],
        &[&r_shell, &r_panel],
    );
    assert_eq!(s.code, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_answer_commands_print_the_shell_text() {
    let fake = Fake::start().await;
    let (sh, pn) = (side(&fake, "ans-shell"), side(&fake, "ans-panel"));
    // A run nobody waits on: the same refusal for each command.
    let (a, b) = (
        new_run(&fake, "router-ans-a").await,
        new_run(&fake, "router-ans-b").await,
    );
    let ctx = ctx_for(&b);
    for (typed, shell_argv) in [
        ("/finish --no-wait", vec!["finish", a.as_str(), "--no-wait"]),
        ("/new-session", vec!["new-session", a.as_str()]),
        ("/say hello there", vec!["say", a.as_str(), "hello there"]),
        ("/try-model opus", vec!["try-model", a.as_str(), "opus"]),
    ] {
        let s = shell(&sh, &shell_argv).await;
        let (_, p) = through_the_box(&fake, &pn, typed, &ctx).await;
        same(typed, &s, &p.unwrap(), &[&sh, &pn], &[&a, &b]);
        assert_eq!(s.code, 1, "{typed}: {s:?}");
        assert!(s.err.contains("is not waiting for you"), "{s:?}");
    }
    // A run with an open question: finish, with the answer queued.
    let (c, d) = (
        new_run(&fake, "router-ans-c").await,
        new_run(&fake, "router-ans-d").await,
    );
    for r in [&c, &d] {
        fake.mem.add_agent(r, "direct", "root", "running");
    }
    fake.mem.needs_input(&c, "engine_stop");
    fake.mem.needs_input(&d, "engine_stop");
    let s = shell(&sh, &["finish", &c, "--no-wait"]).await;
    let (_, p) = through_the_box(&fake, &pn, "/finish --no-wait", &ctx_for(&d)).await;
    same("finish", &s, &p.unwrap(), &[&sh, &pn], &[&c, &d]);
    assert_eq!(s.code, 0, "{s:?}");
    assert_eq!(
        fake.mem.controls_of(&c).len(),
        fake.mem.controls_of(&d).len()
    );
    // The text of a message is sent exactly as typed: quotes, an apostrophe and a dash stay.
    let (e, f) = (
        new_run(&fake, "router-ans-e").await,
        new_run(&fake, "router-ans-f").await,
    );
    for r in [&e, &f] {
        fake.mem.add_agent(r, "direct", "root", "running");
    }
    fake.mem.needs_input(&e, "engine_stop");
    let q_f = fake.mem.needs_input(&f, "engine_stop");
    let message = "don't \"quote\" me -- --no-wait";
    let s = shell(&sh, &["say", &e, "--no-wait", "--text", message]).await;
    assert_eq!(s.code, 0, "{s:?}");
    // The stand-in plays agentd: it acknowledges the answer once it is posted.
    let acker = {
        let (fake, f, q) = (fake.clone(), f.clone(), q_f.clone());
        tokio::spawn(async move {
            loop {
                if !fake.mem.posts(&format!("/v1/runs/{f}/input")).is_empty() {
                    fake.mem
                        .input_event(&f, "input-received", &q, json!({"textBytes": 1}));
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
    };
    let (_, p) = through_the_box(&fake, &pn, &format!("/say {message}"), &ctx_for(&f)).await;
    acker.await.unwrap();
    let p = p.unwrap();
    assert_eq!(p.code, 0, "{p:?}");
    // The answer the stand-in queued carries the text exactly as typed.
    let sent: Vec<Option<String>> = fake
        .mem
        .controls_of(&f)
        .into_iter()
        .filter_map(|c| match c.control {
            harness_protocol::api::internal::PendingControl::Instruct { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        vec![Some(message.to_string())],
        "one answer, byte for byte"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn push_typed_in_the_chat_pushes_a_delivered_run_to_a_bare_repository() {
    let fake = Fake::start().await;
    let (run, fx) = delivered(&fake, "router-push").await;
    let (sh, pn) = (side(&fake, "push-shell"), side(&fake, "push-panel"));
    let bare = |s: &Side| {
        let dir = s.h.root.join("remote.git");
        std::fs::create_dir_all(&dir).unwrap();
        git_in(&dir, &["init", "-q", "--bare", "--initial-branch", "main"]).unwrap();
        dir
    };
    let (rsh, rpn) = (bare(&sh), bare(&pn));
    let s = shell(&sh, &["push", &run, &rsh.display().to_string()]).await;
    assert_eq!(s.code, 0, "{s:?}");
    // Without the URL the box asks for it; the stand-in has seen nothing of a push until the second Enter.
    let ctx = ctx_for(&run);
    let before = fake.mem.seen().len();
    let asked = route("ham push", &ctx);
    assert!(
        matches!(asked, RouteOutcome::Incomplete { .. }),
        "{asked:?}"
    );
    let done = ham_core::router::complete(
        match &asked {
            RouteOutcome::Incomplete { argv, .. } => argv,
            _ => unreachable!(),
        },
        &rpn.display().to_string(),
    );
    assert_eq!(fake.mem.seen().len(), before);
    let mut c = Confirmation::new(&done, 0).expect("a push is confirmed");
    assert_eq!(c.expected(), Some(&run[run.len() - 4..]));
    assert_eq!(
        c.press(ConfirmKey::Enter, CONFIRM_DELAY_MS + 1),
        ConfirmStep::Waiting(ham_core::router::Wait::TypeAnswer)
    );
    for ch in run[run.len() - 4..].chars() {
        c.press(ConfirmKey::Char(ch), CONFIRM_DELAY_MS + 2);
    }
    assert_eq!(
        c.press(ConfirmKey::Enter, CONFIRM_DELAY_MS + 3),
        ConfirmStep::Run
    );
    assert_eq!(
        fake.mem.seen().len(),
        before,
        "nothing was sent before the confirmation ran"
    );
    let p = panel(&fake, &pn, &format!("/push {}", rpn.display()), &ctx).await;
    assert_eq!(p.code, 0, "{p:?}");
    // The result line is the same. git's own lines go to the process's standard error, where the shell shows them; the runner
    // leaves them to a caller that has handed the terminal over, so the panel's captured text holds none.
    assert_eq!(
        norm(&s.out, &[&sh, &pn], &[&run]),
        norm(&p.out, &[&sh, &pn], &[&run])
    );
    assert!(s.err.contains("[new branch]"), "{}", s.err);
    assert!(p.err.is_empty(), "{}", p.err);
    let branch = format!("harness/{run}");
    for r in [&rsh, &rpn] {
        assert_eq!(
            git_in(r, &["rev-parse", &format!("refs/heads/{branch}")]).unwrap(),
            fx.head,
            "the remote's head equals the run's head"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Lines that must send nothing.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_chat_and_the_start_form_send_nothing_to_the_stand_in() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-nothing").await;
    let ctx = ctx_for(&run);
    let before = fake.mem.seen().len();
    let started = fake.mem.inner.lock().unwrap().runs.len();
    for line in [
        "/cancle",
        "ham cancle",
        "/nonsense",
        "//cancel",
        "/export",
        "/now hello",
        "ham \"build X\" --s3-only --direct",
        "ham build --s3-only --direct",
        "ham \"build X\"",
        "/help",
        "/new",
        "/open",
        "/say",
        "/say --run nope hi",
        "/cancel\nmore",
        "/send hello",
        "hello there",
        "/usr/bin/env is missing",
        " /cancel",
        "",
    ] {
        let o = route(line, &ctx);
        assert!(
            !matches!(
                o,
                RouteOutcome::Command { .. } | RouteOutcome::Incomplete { .. }
            ),
            "{line:?} must not be a command: {o:?}"
        );
    }
    // A pasted `/cancel` is a command that waits for a second Enter; without it nothing is sent.
    let pasted = RouteContext {
        focused_run: Some(run.clone()),
        tainted: true,
    };
    let o = route("/cancel", &pasted);
    let mut c = Confirmation::new(&o, 0).unwrap();
    assert_eq!(
        c.press(ConfirmKey::Enter, 10),
        ConfirmStep::Waiting(ham_core::router::Wait::TooSoon)
    );
    assert_eq!(c.press(ConfirmKey::Esc, 20), ConfirmStep::Cancelled);
    assert_eq!(
        fake.mem.seen().len(),
        before,
        "nothing reached the stand-in"
    );
    assert_eq!(
        fake.mem.inner.lock().unwrap().runs.len(),
        started,
        "no run was started"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watch_and_the_start_form_are_not_run_by_the_panel_runner() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-nonpanel").await;
    let pn = side(&fake, "np-panel");
    let before = fake.mem.seen().len();
    let (p, _) = panel_full(&fake, &pn, "/watch", &ctx_for(&run)).await;
    assert_eq!(p.code, 2, "{p:?}");
    assert!(p.err.contains("watch"), "{p:?}");
    // A start is built by hand here: the router never returns one as a command, and the runner refuses it.
    let start = ham_core::command::parse(&["x", "--s3-only", "--direct"]).unwrap();
    let api = api(&fake);
    let env = |_: &str| None;
    let out = run_captured(
        &start,
        &ExecContext {
            api: &api,
            cfg: &pn.cfg,
            downloads: &pn.h.downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    assert_eq!(out.code, 2);
    assert!(
        out.stderr_text().contains("New run form"),
        "{}",
        out.stderr_text()
    );
    assert_eq!(
        fake.mem.seen().len(),
        before,
        "nothing reached the stand-in"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b804_update_is_not_run_by_the_panel_runner() {
    // `ham update` runs from a shell: the runner of the box answers every form with the line that says so, exit 2, and does nothing else. No
    // request reaches the stand-in and no copy of a version appears in the downloads directory.
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-update").await;
    let pn = side(&fake, "up-panel");
    let before = fake.mem.seen().len();
    for line in [
        "/update",
        "/update --yes",
        "/update --check",
        "ham update --no-wait",
    ] {
        let (p, _) = panel_full(&fake, &pn, line, &ctx_for(&run)).await;
        assert_eq!(p.code, 2, "{line}: {p:?}");
        assert_eq!(
            p.err,
            "usage: ham update runs from a shell: it waits for your runs and hands the terminal to setup\n",
            "{line}"
        );
        assert!(p.out.is_empty(), "{line}: {}", p.out);
    }
    assert_eq!(
        fake.mem.seen().len(),
        before,
        "nothing reached the stand-in"
    );
    let copies: Vec<String> = std::fs::read_dir(&pn.h.downloads)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with("ham-update-"))
                .collect()
        })
        .unwrap_or_default();
    assert!(copies.is_empty(), "{copies:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standard_input_is_not_read_in_the_panel() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-stdin").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.needs_input(&run, "engine_stop");
    let pn = side(&fake, "stdin-panel");
    let inv = ham_core::command::parse(&["say", run.as_str(), "-"]).unwrap();
    let api = api(&fake);
    let env = |_: &str| None;
    let out = run_captured(
        &inv,
        &ExecContext {
            api: &api,
            cfg: &pn.cfg,
            downloads: &pn.h.downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    assert_eq!(out.code, 1);
    assert!(
        out.stderr_text().contains("standard input"),
        "{}",
        out.stderr_text()
    );
    // With a reader given, the text is what it returns.
    let reader = || Ok("from the box".to_string());
    let out = run_captured(
        &ham_core::command::parse(&["say", run.as_str(), "-", "--no-wait"]).unwrap(),
        &ExecContext {
            api: &api,
            cfg: &pn.cfg,
            downloads: &pn.h.downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: Some(&reader),
        },
    )
    .await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
}

// ---------------------------------------------------------------------------------------------------------------------------------
// The shell: a mistyped command word, no terminal.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shell_names_the_closest_command_for_a_mistyped_word_and_exits_2() {
    let fake = Fake::start().await;
    let sh = side(&fake, "typo-shell");
    for (args, closest) in [
        (vec!["pul"], "pull"),
        (vec!["cancle"], "cancel"),
        (vec!["psuh"], "push"),
        (vec!["modles", "--json"], "models"),
    ] {
        let o = shell(&sh, &args).await;
        assert_eq!(o.code, 2, "{args:?}: {o:?}");
        assert!(
            o.err.contains(&format!("closest: {closest}")) && o.err.contains("--s3-only"),
            "{args:?}: {}",
            o.err
        );
        if args.contains(&"--json") {
            // Issue 1367: under --json the usage error is also one JSON object on standard output.
            let v: serde_json::Value =
                serde_json::from_str(o.out.trim()).unwrap_or_else(|_| panic!("{}", o.out));
            assert_eq!(o.out.lines().count(), 1, "{}", o.out);
            assert_eq!(v["error"]["code"], "usage", "{}", o.out);
        } else {
            assert!(o.out.is_empty(), "{}", o.out);
        }
    }
    // A prompt that is a real word still gets the old message about the missing target, and a complete start form is not refused.
    let o = shell(&sh, &["hello"]).await;
    assert_eq!(o.code, 2);
    assert!(o.err.contains("exactly one of --repo"), "{}", o.err);
    // No arguments and no terminal: the usage line, exit 2.
    let o = shell(&sh, &[]).await;
    assert_eq!(o.code, 2);
    assert!(o.err.contains("ham <command>"), "{}", o.err);
    for name in ham_core::registry::subcommand_names() {
        assert!(o.err.contains(name), "{name} missing from {}", o.err);
    }
}

/// Issues 1068 and 1079: the runner of the terminal app answers a watch with `--once` or `--no-download` with one sentence: they are
/// options of a shell, and a plain watch opens the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1079_the_panel_runner_says_that_once_and_no_download_are_for_a_shell() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "router-once").await;
    let pn = side(&fake, "once-panel");
    for line in [
        format!("/watch {run} --once"),
        format!("/watch {run} --no-download"),
    ] {
        let (p, _) = panel_full(&fake, &pn, &line, &ctx_for(&run)).await;
        assert_eq!(p.code, 2, "{line}: {p:?}");
        assert!(
            p.err
                .contains("--no-download and --once are options of ham watch in a shell"),
            "{line}: {p:?}"
        );
    }
}
