//! Issue 1364: `ham watch <runId> --events [--tail <n>]` as a script runs it, against the stand-in service. An active run that has a
//! session, a status, a message tail, a tool call and a notice of the memory guard: the command prints the run's progress-feed events
//! recorded so far, oldest first (text: one line per event that starts with its role word; `--json`: one `{"event": ...}` line per
//! event), then exactly what `ham watch <runId> --once` prints for the run, and returns with the code of the run's state (10 while it
//! is active) without following the run or reading its zip. `--tail <n>` keeps the newest n events. In the terminal app the runner
//! refuses `--events`, as it refuses `--once`: it is an option of a shell.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::envelope::EventType;
use home::{Home, new_run, text};
use serde_json::{Value, json};
use std::process::{Output, Stdio};
use std::time::Duration;
use support::Fake;

/// One word: `home::new_run` makes the start's idempotency key of it.
const PROMPT: &str = "Write-calc.py";
const SAID: &str = "I will write calc.py first.";
const TOOL: &str = "write_to_file: calc.py";
const HELD: [&str; 2] = [
    "The session machine is running out of memory and has 1003 MiB left.",
    "No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case.",
];

/// An active run of the stand-in that worked: its session started, its status, a tail of the engine's message, one tool call that
/// completed and a notice of the memory guard in two sentences.
async fn working(fake: &Fake) -> String {
    let run = new_run(fake, PROMPT).await;
    let mem = &fake.mem;
    mem.harness(
        &run,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": support::MODEL}),
    );
    mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "active", "phase": "green"}),
    );
    mem.agent(
        &run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "message", "text": SAID}),
    );
    mem.agent(
        &run,
        "direct",
        EventType::ToolSummary,
        json!({"toolCallId": "c1", "title": TOOL, "kind": "edit", "status": "pending"}),
    );
    mem.agent(
        &run,
        "direct",
        EventType::TurnProgress,
        json!({"toolCallId": "c1", "status": "completed"}),
    );
    mem.agent(
        &run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "memory_guard", "outageMinutes": null,
               "detail": HELD.join(" "), "memoryGuard": {"what": "held", "lines": HELD}}),
    );
    run
}

/// The program as a script runs it (no terminal, stdin closed), ended after 60 s: a command that followed the active run would hang.
async fn ham(h: &Home, args: &[&str]) -> Output {
    let mut cmd = home::command(h, args, &[]);
    cmd.stdin(Stdio::null());
    tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("the command did not return within 60 s: it followed the run")
        .unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

/// The requests that fetch a zip or an artifact of the run: the artifact list or a presigned download.
fn downloads(fake: &Fake, run: &str) -> Vec<String> {
    fake.mem
        .seen()
        .into_iter()
        .filter(|s| {
            s.path.contains(run) && (s.path.contains("artifacts") || s.path.contains("download"))
        })
        .map(|s| format!("{} {}", s.method, s.path))
        .collect()
}

/// The reads of the run itself (`GET /v1/runs/{id}`, the owner check).
fn run_reads(fake: &Fake, run: &str) -> usize {
    let path = format!("/v1/runs/{run}");
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "GET" && s.path.ends_with(&path))
        .count()
}

fn downloaded(h: &Home) -> Vec<String> {
    std::fs::read_dir(&h.downloads)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1364_events_prints_the_runs_events_in_order_then_the_once_line_and_returns_10() {
    let fake = Fake::start().await;
    let run = working(&fake).await;
    let h = home::home(&fake, "i1364-events");
    let reads_before = run_reads(&fake, &run);
    let o = ham(&h, &["watch", &run, "--events"]).await;
    assert_eq!(o.status.code(), Some(10), "an active run\n{}", said(&o));
    assert_eq!(
        run_reads(&fake, &run) - reads_before,
        1,
        "one owner check, no second read of the run\n{}",
        said(&o)
    );
    let out = text(&o.stdout);
    let lines: Vec<&str> = out.lines().collect();
    let events = [
        format!("you {PROMPT}"),
        format!("cline {SAID}"),
        format!("tool {TOOL} (completed)"),
        format!("notice {}", HELD[0]),
        format!("notice {}", HELD[1]),
    ];
    assert!(lines.len() > events.len(), "{}", said(&o));
    assert_eq!(
        lines[..events.len()],
        events.iter().map(String::as_str).collect::<Vec<_>>()[..],
        "the events in order, the memory notice among them\n{}",
        said(&o)
    );
    // Then what `--once` prints for the same run, so `tail -1` still reads the state.
    let once = ham(&h, &["watch", &run, "--once"]).await;
    assert_eq!(once.status.code(), Some(10), "{}", said(&once));
    let once_out = text(&once.stdout);
    assert!(
        once_out.starts_with(&format!("run {run} active")),
        "{}",
        said(&once)
    );
    assert_eq!(
        lines[events.len()..].join("\n") + "\n",
        once_out,
        "after the events, the lines of --once\n{}",
        said(&o)
    );
    // The label of the progress feed is said once, on standard error only.
    let label = ham_core::chat::PROGRESS_FEED_LABEL;
    assert_eq!(text(&o.stderr).matches(label).count(), 1, "{}", said(&o));
    assert!(!out.contains(label), "{}", said(&o));
    // Nothing was followed or downloaded.
    assert!(
        downloads(&fake, &run).is_empty(),
        "{:?}",
        downloads(&fake, &run)
    );
    assert!(downloaded(&h).is_empty(), "{:?}", downloaded(&h));
    // `--once` and `--no-download` beside it change nothing.
    let both = ham(&h, &["watch", &run, "--once", "--events", "--no-download"]).await;
    assert_eq!(both.status.code(), Some(10), "{}", said(&both));
    assert_eq!(text(&both.stdout), out, "{}", said(&both));
    assert!(
        downloads(&fake, &run).is_empty(),
        "{:?}",
        downloads(&fake, &run)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1364_events_json_prints_one_event_line_per_event_then_the_once_run_line() {
    let fake = Fake::start().await;
    let run = working(&fake).await;
    let h = home::home(&fake, "i1364-events-json");
    let o = ham(&h, &["watch", &run, "--events", "--json"]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let lines: Vec<Value> = text(&o.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{l}: {e}")))
        .collect();
    assert_eq!(lines.len(), 6, "five events and the run\n{}", said(&o));
    let events: Vec<&Value> = lines[..5].iter().map(|l| &l["event"]).collect();
    for (l, e) in lines[..5].iter().zip(&events) {
        assert_eq!(l.as_object().unwrap().len(), 1, "{l}");
        assert!(e["id"].as_str().is_some_and(|i| !i.is_empty()), "{e}");
        assert!(e["head"].is_string() && e["body"].is_string(), "{e}");
    }
    assert_eq!(events[0]["role"], "you", "{}", events[0]);
    assert_eq!(events[0]["kind"], "message", "{}", events[0]);
    assert_eq!(events[0]["body"], PROMPT, "{}", events[0]);
    assert_eq!(events[1]["role"], "cline", "{}", events[1]);
    assert_eq!(events[1]["kind"], "message", "{}", events[1]);
    assert_eq!(events[1]["body"], SAID, "{}", events[1]);
    for key in ["toolKind", "status", "truncated"] {
        assert!(events[1].get(key).is_none(), "{key}: {}", events[1]);
    }
    assert_eq!(events[2]["role"], "tool", "{}", events[2]);
    assert_eq!(events[2]["kind"], "tool-call", "{}", events[2]);
    assert_eq!(events[2]["head"], TOOL, "{}", events[2]);
    assert_eq!(events[2]["toolKind"], "edit", "{}", events[2]);
    assert_eq!(events[2]["status"], "completed", "{}", events[2]);
    for (e, sentence) in events[3..].iter().zip(HELD) {
        assert_eq!(e["role"], "notice", "{e}");
        assert_eq!(e["kind"], "notice", "{e}");
        assert_eq!(e["body"], sentence, "{e}");
    }
    // The last line is the line of `--once --json`.
    let once = ham(&h, &["watch", &run, "--once", "--json"]).await;
    assert_eq!(once.status.code(), Some(10), "{}", said(&once));
    let once_line: Value = serde_json::from_str(text(&once.stdout).trim()).unwrap();
    assert!(once_line["run"].is_object(), "{once_line}");
    assert_eq!(lines[5], once_line, "{}", said(&o));
    // Standard output holds JSON lines only.
    assert!(!text(&o.stdout).contains(ham_core::chat::PROGRESS_FEED_LABEL));
    assert!(
        downloads(&fake, &run).is_empty(),
        "{:?}",
        downloads(&fake, &run)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1364_tail_keeps_only_the_newest_events() {
    let fake = Fake::start().await;
    let run = working(&fake).await;
    let h = home::home(&fake, "i1364-tail");
    let o = ham(&h, &["watch", &run, "--events", "--tail", "2"]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let out = text(&o.stdout);
    let lines: Vec<&str> = out.lines().collect();
    let newest = [format!("notice {}", HELD[0]), format!("notice {}", HELD[1])];
    assert!(lines.len() >= 3, "{}", said(&o));
    assert_eq!(
        lines[..2],
        [newest[0].as_str(), newest[1].as_str()],
        "{}",
        said(&o)
    );
    assert!(
        lines[2].starts_with(&format!("run {run} active")),
        "{}",
        said(&o)
    );
    assert_eq!(lines.len(), 3, "{}", said(&o));
    let j = ham(&h, &["watch", &run, "--events", "--tail", "2", "--json"]).await;
    assert_eq!(j.status.code(), Some(10), "{}", said(&j));
    let lines: Vec<Value> = text(&j.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "{}", said(&j));
    assert_eq!(lines[0]["event"]["body"], HELD[0], "{}", said(&j));
    assert_eq!(lines[1]["event"]["body"], HELD[1], "{}", said(&j));
    assert!(lines[2]["run"].is_object(), "{}", said(&j));
    // A tail longer than the events prints them all.
    let all = ham(&h, &["watch", &run, "--events", "--tail", "500"]).await;
    let every = ham(&h, &["watch", &run, "--events"]).await;
    assert_eq!(all.status.code(), Some(10), "{}", said(&all));
    assert_eq!(text(&all.stdout), text(&every.stdout), "{}", said(&all));
    assert!(
        downloads(&fake, &run).is_empty(),
        "{:?}",
        downloads(&fake, &run)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1364_the_refusals_exit_2_and_name_the_form() {
    let fake = Fake::start().await;
    let run = working(&fake).await;
    let h = home::home(&fake, "i1364-refusals");
    for args in [
        vec!["watch", run.as_str(), "--tail", "2"],
        vec!["watch", run.as_str(), "--events", "--tail", "0"],
        vec!["watch", "--session", "nightly", "--events"],
    ] {
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(2), "{args:?}\n{}", said(&o));
        assert!(
            text(&o.stderr).contains("ham watch [<runId>] --events [--tail <n>]"),
            "{args:?}\n{}",
            said(&o)
        );
        assert!(text(&o.stdout).is_empty(), "{args:?}\n{}", said(&o));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1364_the_terminal_apps_runner_says_events_is_for_a_shell() {
    use ham_core::router::{RouteContext, RouteOutcome, route};
    let fake = Fake::start().await;
    let run = working(&fake).await;
    let h = home::home(&fake, "i1364-panel");
    let cfg = ham_core::config::parse_config(
        &std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap(),
    )
    .unwrap();
    let api = ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ));
    let ctx = RouteContext {
        focused_run: Some(run.clone()),
        tainted: false,
    };
    let env = |_: &str| -> Option<String> { None };
    for line in [
        format!("/watch {run} --events"),
        format!("/watch {run} --events --tail 2"),
    ] {
        let invocation = match route(&line, &ctx) {
            RouteOutcome::Command { invocation, .. } => invocation,
            other => panic!("{line}: {other:?}"),
        };
        let out = ham::cli::run_captured(
            &invocation,
            &ham::cli::ExecContext {
                api: &api,
                cfg: &cfg,
                downloads: &h.downloads,
                chunk: 16 << 20,
                env: &env,
                stdin: None,
            },
        )
        .await;
        assert_eq!(out.code, 2, "{line}: {}", out.stderr_text());
        assert!(
            out.stderr_text()
                .contains("--events is an option of ham watch in a shell"),
            "{line}: {}",
            out.stderr_text()
        );
    }
    assert!(downloads(&fake, &run).is_empty());
}
