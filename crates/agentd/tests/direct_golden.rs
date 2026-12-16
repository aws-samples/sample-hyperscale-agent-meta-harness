//! Golden event streams of the direct driver: the record of what a run says and does, taken BEFORE the module
//! seam (`direct/hooks.rs`) existed and kept byte for byte afterwards. Each scenario runs the whole agent in process against the fake
//! AWS and the fake ACP engine and compares one normalized document with `tests/golden/<name>.json`:
//!
//! - `wire`: every line of the fake engine's own log, i.e. what agentd wrote to the engine and what the engine answered, in order;
//! - `events`: every agent event agentd posted, in posting order (type and payload);
//! - `complete`: the `turn-complete` request; `summary`: the uploaded `summary.json`; `prompts`: the text of each `session/prompt`;
//! - `agentd_log`: the lines agentd logged (with their numbers normalized).
//!
//! Normalization removes only what differs between two runs of the same code: event ids and ULIDs, timestamps, git object ids,
//! scratch paths and every number whose key names a duration in seconds or milliseconds (`waitS`, `backoffS`, `runS`, ...) or a byte size (`promptBytes`, `bundleBytes`, ...). Order,
//! counts, kinds, texts and every other value stay.
//!
//! A change to the golden files is a change of the driver's observable behaviour and needs a reason in its commit. To record them:
//! `GOLDEN_UPDATE=1 cargo nextest run -p agentd --test direct_golden` (on a build host, from the tree whose behaviour is the baseline).
#![allow(clippy::unwrap_used)]

mod common;
mod direct_support;

use agentd::config::Config;
use agentd::direct::transcript::settings::Settings;
use direct_support::{Answer, CfgEdit, Direct, Opts, sha};
use harness_protocol::api::v1::ContinueSettings;
use harness_protocol::common::Protocol;
use harness_protocol::direct::{DirectModelSpec, DirectOutcome, InstructAction, s3 as keys};
use harness_protocol::envelope::EventType;
use regex::Regex;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const FRESH: &str = "fresh_session_done";

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.json"))
}

/// True for a key whose number differs between two runs of the same code: a duration, a clock reading, or the size of a text that
/// holds a scratch path.
fn is_variable_key(key: &str) -> bool {
    key.ends_with('S')
        || key.ends_with("Bytes")
        || key.ends_with("Ms")
        || key.ends_with("_s")
        || key.ends_with("_ms")
        || matches!(key, "ms" | "seq" | "bytes")
}

struct Norm {
    ulid: Regex,
    time: Regex,
    sha40: Regex,
    sha64: Regex,
    dir: String,
}

impl Norm {
    fn new(dir: &str) -> Self {
        Self {
            ulid: Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap(),
            time: Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z").unwrap(),
            sha40: Regex::new(r"\b[0-9a-f]{40}\b").unwrap(),
            sha64: Regex::new(r"\b[0-9a-f]{64}\b").unwrap(),
            dir: dir.to_string(),
        }
    }

    fn text(&self, s: &str) -> String {
        let s = s.replace(&self.dir, "<dir>");
        let s = self.time.replace_all(&s, "<time>");
        let s = self.sha64.replace_all(&s, "<sha256>");
        let s = self.sha40.replace_all(&s, "<sha>");
        // The run id of the test harness is a 26-character ULID-shaped constant; it is kept readable.
        self.ulid
            .replace_all(&s, |c: &regex::Captures| {
                if &c[0] == direct_support::RUN {
                    "<run>".to_string()
                } else {
                    "<ulid>".to_string()
                }
            })
            .to_string()
    }

    /// A log line: texts normalized, and every number that follows a word like `in`, `after` or `for` left alone except those that
    /// are durations in seconds written as `<n> s`.
    fn log_line(&self, s: &str) -> String {
        let t = self.text(s);
        let secs = Regex::new(r"\b\d+(\.\d+)? ?(s|ms)\b").unwrap();
        let t = secs.replace_all(&t, "<n>s").to_string();
        // counts of dropped or buffered bytes and pids vary; the test only needs the shape of the line
        let pid = Regex::new(r"\b(pid|owner_uid)[= ]\d+").unwrap();
        let t = pid.replace_all(&t, "$1=<n>").to_string();
        // The worker's save line (here the one of the copy of the end) names times in milliseconds and sizes in bytes; the
        // copy's number, what started the save, what it found of the engine's head and what came of the keep stay.
        if t.contains("direct turn copy look n=") {
            let save =
                Regex::new(r"\b(total|tidy|tree|head|commit|bundle|hash|store|bytes|kept)=\d+")
                    .unwrap();
            return save.replace_all(&t, "$1=<n>").to_string();
        }
        // The line of the first read of a cancel stays pinned, its word does not. The word says what the run was held
        // for when the cancel was read, and in the runs of this file the answer that carries the cancel is read while the run
        // starts up: nothing in the code forces that read to come before the first prompt is open. One of the three fixed
        // words must stand there; each word is held by the driver's state in `b1015_cancel_read_line.rs`.
        if t.starts_with("direct turn cancel read: ") {
            let word =
                Regex::new(r"held for (nothing|the engine at work|the claim wait), at ").unwrap();
            return word.replace(&t, "held for <word>, at ").to_string();
        }
        t
    }

    fn value(&self, key: &str, v: &Value) -> Value {
        match v {
            Value::String(s) => Value::String(self.text(s)),
            Value::Number(_) if is_variable_key(key) => json!("<n>"),
            Value::Array(a) => Value::Array(a.iter().map(|x| self.value(key, x)).collect()),
            Value::Object(o) => Value::Object(
                o.iter()
                    .map(|(k, x)| (self.text(k), self.value(k, x)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

/// The document one scenario produced.
fn document(d: &Direct) -> Value {
    let n = Norm::new(d.dir.to_str().unwrap());
    // What the fake engine saw and said, one entry per line of its log; the parsed JSON when the line carries it.
    let wire: Vec<Value> = d
        .fake_engine_log()
        .lines()
        .map(|l| {
            for dir in ["in ", "out "] {
                if let Some(j) = l.strip_prefix(dir)
                    && let Ok(v) = serde_json::from_str::<Value>(j)
                {
                    return json!({ dir.trim(): n.value("", &v) });
                }
            }
            json!(n.log_line(l))
        })
        .collect();
    let events: Vec<Value> = d
        .aws
        .events()
        .into_iter()
        .map(|(t, v)| json!({ "type": serde_json::to_value(t).unwrap(), "payload": n.value("", &v) }))
        .collect();
    let complete: Vec<Value> = d
        .aws
        .complete()
        .iter()
        .map(|c| n.value("", &serde_json::to_value(c).unwrap()))
        .collect();
    let summary = d
        .aws
        .get(&harness_protocol::direct::s3::summary_key(
            direct_support::RUN,
        ))
        .map(|b| serde_json::from_slice::<Value>(&b).unwrap())
        .map(|v| n.value("", &v));
    let log: Vec<String> = d
        .log
        .lines()
        .iter()
        .map(|l| n.log_line(l))
        // Lines of the test harness itself (server start, listener) and nothing else are left out.
        .collect();
    json!({
        "wire": wire,
        "events": events,
        "complete": complete,
        "summary": summary,
        "prompts": d.prompts_received().iter().map(|p| n.text(p)).collect::<Vec<_>>(),
        "agentd_log": log,
    })
}

/// The value with the keys of every object in sorted order. `serde_json` keeps keys sorted unless some crate of the build turns on
/// `preserve_order`, which a workspace build does, and then it keeps insertion order. The
/// files must read the same either way.
fn sorted(v: Value) -> Value {
    match v {
        Value::Object(o) => {
            let mut entries: Vec<(String, Value)> = o.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, x)| (k, sorted(x))).collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(sorted).collect()),
        other => other,
    }
}

fn pretty(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(&sorted(v.clone())).unwrap();
    s.push('\n');
    s
}

/// Compares the scenario with its golden file, or writes the file when `GOLDEN_UPDATE` is set.
fn check(name: &str, d: &Direct) {
    let got = pretty(&document(d));
    let path = golden_path(name);
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("no golden file {}: {e}", path.display()));
    if got != want {
        // The first differing line is the quickest way to the cause; the whole new document is written next to the scratch dir.
        let out = d.dir.join(format!("{name}.actual.json"));
        std::fs::write(&out, &got).unwrap();
        let first = got
            .lines()
            .zip(want.lines())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| got.lines().count().min(want.lines().count()));
        panic!(
            "golden {name} differs at line {} (actual document: {})\n  golden: {:?}\n  actual: {:?}",
            first + 1,
            out.display(),
            want.lines().nth(first),
            got.lines().nth(first)
        );
    }
}

/// The options every golden scenario starts from. Agentd copies the work after a tool call and on a timer while the engine works, and
/// whether such a copy is stored before a short scenario ends depends on timing; with the looks off (`snapshotEveryS` 0) each stream holds
/// the one copy every run makes, the copy of the end, at the same place every time.
///
/// Issue 1169: the streams were recorded on a host without the worker image's goal plugin folder, so the goal module was not in the
/// run. A ham session has that folder (`/opt/harness/engine/plugins`), the module joined its runs and 13 of the 19 tests failed at its
/// first line. Every golden run is therefore on a host whose plugin folder is an empty folder of its own, whatever the machine has;
/// the engine has no user of its own on either host (`Config::engine_user` of the rig is `None`). The streams hold no line of the
/// secret scan of the end commit either, so a golden run names no scanner (`Opts::host_gitleaks`): the rig's default is the worker
/// image's gitleaks, which a ham session and a clean-checkout report have and a host without that image's tools lacks. Where agentd binds its
/// credential socket is the rig's own too, short enough for a unix socket under any `TMPDIR` (`direct_support::short_runtime_dir`).
fn golden_opts() -> Opts {
    Opts {
        snapshot_every_s: Some(0),
        host_plugin_dir: Some(common::scratch("no-plugins")),
        host_gitleaks: Some(None),
        ..Opts::default()
    }
}

async fn run(d: &Direct) {
    d.invoke().await;
    d.wait_healthy().await;
}

fn route_spec(id: &str) -> DirectModelSpec {
    DirectModelSpec {
        id: id.into(),
        region: "us-east-1".into(),
        protocol: Protocol::Converse,
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
        default_reasoning_effort: None,
    }
}

fn quick(more: impl FnOnce(&mut Config) + 'static) -> Option<CfgEdit> {
    Some(Box::new(move |c: &mut Config| {
        c.direct.provider_retries = 3;
        c.direct.engine_stop_resumes = 1;
        c.direct.provider_retry_pause = Duration::from_millis(20);
        c.direct.failover_wait = Duration::from_millis(100);
        c.direct.failover_wait_cap = Duration::from_millis(200);
        c.direct.failover_probe = false;
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
        more(c);
    }))
}

// ---- the scenarios ------------------------------------------------------------------------------------------------------------

/// The plain run: one prompt, tool calls, files written, reported done, everything delivered.
#[tokio::test(flavor = "multi_thread")]
async fn golden_reported_done() {
    let d = Direct::start(golden_opts()).await;
    run(&d).await;
    check("reported_done", &d);
}

/// The optional nudge: a second prompt after an end_turn that did not say DONE.
#[tokio::test(flavor = "multi_thread")]
async fn golden_nudge() {
    let text = "Re-read my request. Reply DONE if it is all done.";
    let d = Direct::start(Opts {
        scenario: "nudge_done",
        nudge: Some(ContinueSettings {
            text: text.into(),
            sha256: sha(text.as_bytes()),
            max_nudges: 3,
        }),
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("nudge", &d);
}

/// The provider ladder: three resumes on the model, a switch to the other profile, one more resume, done.
#[tokio::test(flavor = "multi_thread")]
async fn golden_retry_and_switch() {
    let d = Direct::start(Opts {
        scenario: "provider_down_then_done",
        edit_cfg: quick(|_| {}),
        failover: vec![route_spec(OPUS_GLOBAL)],
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("retry_and_switch", &d);
}

/// The engine's own brake: the loop guard stops the prompt `cancelled`, the harness resumes once on the same route and model.
#[tokio::test(flavor = "multi_thread")]
async fn golden_engine_stop() {
    let d = Direct::start(Opts {
        scenario: "loop_guard_always",
        edit_cfg: quick(|_| {}),
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("engine_stop", &d);
}

/// The user's cancel (`ham stop`) while the prompt is open.
#[tokio::test(flavor = "multi_thread")]
async fn golden_user_cancel() {
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 60,
        ..golden_opts()
    })
    .await;
    d.aws.cancel_on(EventType::TurnStarted);
    run(&d).await;
    check("user_cancel", &d);
}

/// A give-up, a question to the user, the user's words in the same session, the work done.
#[tokio::test(flavor = "multi_thread")]
async fn golden_question_and_message() {
    let d = Direct::start(Opts {
        scenario: "gave_up_then_done",
        input_wait_s: Some(30),
        edit_cfg: quick(|_| {}),
        ..golden_opts()
    })
    .await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt)
            .text("The tests contradict nothing: add the function and fix the test."),
    );
    run(&d).await;
    check("question_and_message", &d);
}

/// A loop-guard stop, a question, the user's request for a fresh session, the new session finishing the work.
#[tokio::test(flavor = "multi_thread")]
async fn golden_question_and_fresh_session() {
    let d = Direct::start(Opts {
        scenario: "stuck_engine_stop_then_done",
        engine_env: vec![
            ("FAKE_ACP_NEW_SESSION_SCENARIO", FRESH.into()),
            ("FAKE_ACP_RESTART_SCENARIO", FRESH.into()),
        ],
        input_wait_s: Some(30),
        edit_cfg: quick(|_| {}),
        ..golden_opts()
    })
    .await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::NewSessionWithPrompt).text("Poll the log file instead."),
    );
    run(&d).await;
    check("question_and_fresh_session", &d);
}

/// A failure before the prompt: the request on S3 is not the one the invocation hashed.
#[tokio::test(flavor = "multi_thread")]
async fn golden_setup_failed() {
    let d = Direct::start(Opts {
        tamper_request: true,
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("setup_failed", &d);
}

/// A JSON-RPC error answering the prompt, with the provider retry off: the provider failing.
#[tokio::test(flavor = "multi_thread")]
async fn golden_rpc_error() {
    let d = Direct::start(Opts {
        scenario: "rpc_error",
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("rpc_error", &d);
}

/// The model's refusal.
#[tokio::test(flavor = "multi_thread")]
async fn golden_refusal() {
    let d = Direct::start(Opts {
        scenario: "refusal",
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("refusal", &d);
}

/// An engine that exits before it answers `initialize`.
#[tokio::test(flavor = "multi_thread")]
async fn golden_engine_exits_at_start() {
    let d = Direct::start(Opts {
        rules: vec![],
        engine_env: vec![("WRAP_EXIT", "7".into())],
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("engine_exits_at_start", &d);
}

/// The time limit of the run of [`golden_deadline`], in seconds. The limit counts from the moment the worker takes the
/// invocation, so the run has to reach its prompt inside the limit, and how long that takes is the host's.
/// Alone the start takes 0.15 to 0.22 s. On two processors of a machine with 64, each shared by 16 runs of this test and 64
/// busy loops, the largest start measured was 39.1 s; with 56 busy loops on each it was 38.0 s. The limit is the 35 s
/// for which the prompt must be held before it and one and a half times the largest of those starts, rounded up to five
/// seconds: 35 s and 58.6 s give 95 s. It was 15 s, and a start slower than that turned the test red. It was then 75 s, from
/// a largest start of 26.5 s, and the start of 39.1 s left that limit 0.9 s.
///
/// What this test cannot see, because it runs on the real clock with bounds that are wide enough for a busy host
/// ([`CANCEL_WITHIN_S`], [`ENDED_WITHIN_S`]): a limit that fires too late by less than the bound on the cancel, and a limit
/// that fires too soon by less than the time the host takes from the limit to the look that finds the cancel. The exact moment
/// of the limit is held on a clock that the test moves, in `tests/b993_limit_moment.rs`: no cancel one tick before the limit,
/// the cancel at the limit. This test shows that the limit ends a real run and that the document of that run is the recorded
/// one.
///
/// What the test did at these bounds, on that machine. Alone it passed in 100 of 100 runs. On two processors that were each
/// shared by 16 runs and 56 busy loops, with a job of script tests beside the first runs, it passed in 100 of 100 runs (the
/// start up to 38.5 s, the cancel's look up to 6.5 s after the limit, the result up to 17.2 s after that look).
/// With 64 busy loops on each it passed in 100 of 100 runs (24.6 s, 3.4 s, 20.5 s). On one processor shared by
/// 16 runs and 96 busy loops it passed in 32 of 32 runs (33.5 s, 5.9 s, 31.3 s); with a bound of 25 s on the end
/// every run was refused there. A worker whose limit came 10 s too soon or 30 s too late was refused in 20 of 20 runs, alone
/// and under the crowd of 64 busy loops. So were a worker that ends the run at once and one whose limit stops nothing, alone.
const DEADLINE_LIMIT_S: u32 = 95;

/// The options of the run of [`golden_deadline`]: the stand-in engine holds the prompt, and the session writes no beat. A quiet
/// session writes a beat (`turn.progress` with `alive`) when its newest event is one heartbeat interval old, and never sooner than
/// 60 s (`MIN_BEAT_EVERY`). This run is quiet for longer than that while its prompt is held, and whether a beat would fall before
/// the limit or into the end of the run depends on how fast the host started the run. With the heartbeat interval at an hour the
/// stream holds no beat, as it held none when the run was 15 s long. The golden streams leave the looks of the copy task out for
/// the same reason ([`golden_opts`]).
fn deadline_opts() -> Opts {
    Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: DEADLINE_LIMIT_S,
        edit_cfg: Some(Box::new(|c: &mut Config| {
            c.direct.heartbeat_every = Duration::from_secs(3600);
        })),
        ..golden_opts()
    }
}

/// What [`golden_deadline`] does with its run: the looks, the verdict, then the comparison of the document. A run that the
/// verdict refuses ends here with the verdict's sentence, and its document is not compared.
async fn deadline_stream(d: &Direct, limit_s: u32) {
    let looks = run_and_look(d).await;
    let deadline = Deadline::with_limit(Duration::from_secs(u64::from(limit_s)));
    if let Err(why) = deadline.kept_by(&looks) {
        panic!("golden_deadline: {why}");
    }
    println!(
        "TRIGGER PRESENT: the stand-in engine held the prompt {:.2} s after the invocation was sent, had the run's cancel {:.2} s \
         after it and the run ended {:.2} s after it, at its time limit of {limit_s} s",
        looks.held_after.unwrap_or_default().as_secs_f64(),
        looks.cancel_after.unwrap_or_default().as_secs_f64(),
        looks.ended_after.as_secs_f64()
    );
    check("deadline", d);
}

/// The deadline while the prompt is held open.
///
/// The test proves its trigger before it compares the document. The stand-in engine must have had the prompt well before
/// the limit passed (its own line in its log), it must have had the run's cancel at the limit and not before it (its own line
/// again), and the run's result must have come soon after that cancel ([`Deadline::kept_by`]). A host on which the limit passes
/// before the prompt is sent gets the test's own sentence: the document of such a run is the document of another case, the limit
/// before the prompt, and is not compared. What this test cannot see on the real clock, and where the exact moment of the limit
/// is held, stands at [`DEADLINE_LIMIT_S`].
#[tokio::test(flavor = "multi_thread")]
async fn golden_deadline() {
    let d = Direct::start(deadline_opts()).await;
    deadline_stream(&d, DEADLINE_LIMIT_S).await;
}

/// Silence past the provider limit: the cancel, the one resume of the session, the second silence.
#[tokio::test(flavor = "multi_thread")]
async fn golden_silence() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "3600".into())],
        provider_silence_s: Some(1),
        edit_cfg: Some(Box::new(|c: &mut Config| c.direct.auto_sessions_max = 0)),
        ..golden_opts()
    })
    .await;
    run(&d).await;
    check("silence", &d);
}

/// worker-api tells the session of a recorded cancel on every events answer, so that a Cancel a dying session took, or one
/// whose answer was lost, is not lost. A session that lives therefore hears the Cancel again and again. The run is the one of
/// `golden_user_cancel`, event for event: one cancel reaches the engine, the turn ends as stopped by the user, and the end sequence
/// runs once.
#[tokio::test(flavor = "multi_thread")]
async fn b853_a_repeated_cancel_does_not_disturb_the_worker() {
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 60,
        ..golden_opts()
    })
    .await;
    d.aws.cancel_on_every_answer(EventType::TurnStarted);
    run(&d).await;
    assert!(
        d.aws.cancels_told() > 1,
        "TRIGGER PRESENT: the Cancel was told {} time(s)",
        d.aws.cancels_told()
    );
    check("user_cancel", &d);
}

// ---- the deadline while a prompt is held open -------------------------------------------------------------------------

/// The line the stand-in engine writes to its log when it has a prompt and holds it (`FAKE_ACP_HOLD_PROMPTS`): the sign that the
/// prompt is open.
const PROMPT_HELD: &str = "prompt held until session/cancel";

/// The line the stand-in engine writes to its log when it reads a `session/cancel`, before it answers the prompt it holds
/// `cancelled`: the sign that the worker ended the turn. The worker writes that cancel when the run's time limit fires, so the
/// moment a look finds this line is the moment of the limit as the looks can see it, however long the end of the run takes.
const CANCEL_READ: &str = "notification session/cancel";

/// How long after the limit a look must have found the stand-in's line of the cancel, in seconds. Alone a look found
/// it 0.017 to 0.029 s after the limit (100 runs). On two processors, each shared by 16 runs of this test and 64 busy loops, a
/// look found it up to 7.6 s after the limit: the host needs that long to bring the invocation to the worker, the cancel to
/// the stand-in and the test back to its look. On one such processor with 96 busy loops it was 4.2 to 6.6 s. With
/// 56 busy loops on each of two processors and a test job of another kind beside the first runs, a look found it 11.6 s and
/// 15.1 s after the limit in 2 of 100 runs of a right worker. The bound is one and a half times that largest look, rounded up
/// to five seconds. It was 10 s and refused those 2 runs. A limit that fires 25 s or more too late is refused on any host. A
/// limit that fires too soon is refused when it is sooner by more than the time the host takes from the limit to that look.
/// A limit that fires too late by less than the bound passes on a calm host: a worker whose limit came 10 s too late passed
/// in 20 of 20 runs alone (a look found its cancel 10.02 to 10.03 s after the limit), as one 9 s too late did when the bound was
/// 10 s. The exact moment of the limit is held by `tests/b993_limit_moment.rs`, which refused that worker in every run.
const CANCEL_WITHIN_S: u64 = 25;

/// How long after the look that found the cancel the run's result must be there, in seconds. The bound is this test's
/// own: the worker has no such limit, and the recorded document does not need one. The transcript stores the cancel's chunk
/// when the engine is gone, which is early in the end of a run. Alone the result came at most 0.24 s after that look. On two
/// processors, each shared by 16 runs of this test and 64 busy loops, it came up to 24.1 s after it. On one processor shared
/// by 16 runs and 96 busy loops it came up to 33.6 s after it, and the document was the recorded one in 96 of 96 runs there
/// that were not asked for this bound. The bound is one and a half times that largest end, rounded up to five seconds. It
/// was 25 s, one flush period of the transcript less 5 s, and refused every run on that one processor.
const ENDED_WITHIN_S: u64 = 55;

/// What the looks of [`run_and_look`] saw of a run whose stand-in engine holds the prompt.
struct Looks {
    /// How long after the invocation was sent a look first found the stand-in's line [`PROMPT_HELD`]; `None` when the run ended
    /// and the line never came.
    held_after: Option<Duration>,
    /// How long after the invocation was sent a look first found the stand-in's line [`CANCEL_READ`]; `None` when the run ended
    /// and the line never came.
    cancel_after: Option<Duration>,
    /// How long after the invocation was sent a look first found the run's result.
    ended_after: Duration,
}

impl Looks {
    /// The three moments the looks saw, in seconds after the invocation was sent: the last sentence of every refusal of
    /// [`Deadline::kept_by`], so that a red run can be read whole. A moment that no look found reads `none`.
    fn moments(&self) -> String {
        let at = |moment: Option<Duration>| {
            moment.map_or_else(
                || "none".to_string(),
                |moment| format!("{:.2}", moment.as_secs_f64()),
            )
        };
        format!(
            "The looks saw, in seconds after the invocation was sent: prompt {}, cancel {}, result {:.2}",
            at(self.held_after),
            at(self.cancel_after),
            self.ended_after.as_secs_f64()
        )
    }
}

/// What a run must have kept for its document to be the document of the deadline while a prompt is held open.
struct Deadline {
    /// The run's time limit. It counts from the moment the worker takes the invocation, which is after the invocation was sent.
    limit: Duration,
    /// How long before the limit passes the stand-in must have had the prompt.
    held_before: Duration,
    /// How long after the limit a look must have found that the stand-in had the run's cancel.
    cancel_within: Duration,
    /// How long after that look the run's result must be there.
    ended_within: Duration,
}

impl Deadline {
    /// The bounds of the run: the one the transcript module sets with its timer, and the test's own for the cancel and for the
    /// end. The module stores a chunk of the engine connection's messages
    /// one flush period after the first message of the chunk (`Settings::flush_every`, 30 s). The recorded document holds two
    /// chunks: the messages up to the prompt, stored on that timer while the prompt is held, and the cancel with its answer, stored
    /// when the engine is gone. So the prompt must be held one flush period before the limit, or the run ends with one chunk;
    /// that bound keeps 5 s for the store and the looks. A look must find the stand-in's line of the cancel less than
    /// `cancel_within` after `limit` ([`CANCEL_WITHIN_S`]). The result must come less than `ended_within` after that look
    /// ([`ENDED_WITHIN_S`]): the end is counted from the look that found the cancel, so that it is not charged the time the
    /// host took to bring the invocation to the worker and the cancel to the stand-in.
    fn with_limit(limit: Duration) -> Self {
        let flush = Settings::from_env().flush_every;
        Self {
            limit,
            held_before: flush + Duration::from_secs(5),
            cancel_within: Duration::from_secs(CANCEL_WITHIN_S),
            ended_within: Duration::from_secs(ENDED_WITHIN_S),
        }
    }

    /// Whether the run ended by its time limit while the stand-in engine held the prompt, from what the looks saw. The clock
    /// of the looks starts before the clock of the limit, and a look dates what it finds after it found it. So a prompt that a
    /// look found `held_before` before `limit` on the looks' clock was held that long before the limit passed. The cancel that
    /// a limit of the worker's writes is found `limit` or longer after the invocation was sent, on a fast host and on a slow
    /// one: a cancel that a look found before `limit` was not the limit's, and a run that ended with the prompt held and no
    /// cancel was not ended by its limit either. The moment the result came says nothing of when the limit fired, because the
    /// end of a run takes as long as the host makes it; the cancel's line does. A cancel found `cancel_within` or longer after
    /// `limit` is a limit that fired too late, or a host that was too slow at that point. A result found `ended_within` or
    /// longer after the cancel came later than this test lets the end of a run take ([`Deadline::with_limit`]). Each refusal
    /// says what happened in a sentence of its own and none of them is a pass. A host that brings the run to its prompt, to its
    /// cancel or to its end too slowly for these bounds gets the first, the third, the sixth or the seventh sentence, and its
    /// document is not compared. Every refusal ends with the three moments the looks saw ([`Looks::moments`]).
    fn kept_by(&self, looks: &Looks) -> Result<(), String> {
        let limit_s = self.limit.as_secs();
        let ended = looks.ended_after.as_secs_f64();
        let slow = "A host that is too slow for this test does that: run the test again when the host is calmer. A worker that is \
                    slow at this point reads the same";
        let verdict = match (looks.held_after, looks.cancel_after) {
            (None, _) if looks.ended_after >= self.limit => Err(format!(
                "the run's time limit of {limit_s} s passed before the stand-in engine had the prompt: the run ended {ended:.1} s \
                 after the invocation was sent and no prompt was sent. {slow}"
            )),
            (None, _) => Err(format!(
                "the run ended {ended:.1} s after the invocation was sent, before its time limit of {limit_s} s, and the stand-in \
                 engine never had the prompt: the run did not end by its time limit"
            )),
            (Some(held), _) if held + self.held_before > self.limit => Err(format!(
                "the stand-in engine had the prompt only {:.1} s after the invocation was sent, less than {} s before the run's \
                 time limit of {limit_s} s: the transcript's first chunk is then not stored before the limit, and the document of \
                 the run is another. {slow}",
                held.as_secs_f64(),
                self.held_before.as_secs()
            )),
            (Some(held), None) => Err(format!(
                "the run ended {ended:.1} s after the invocation was sent while the stand-in engine held the prompt (it had the \
                 prompt after {:.1} s), and the stand-in engine never had a cancel: the run did not end by its time limit of \
                 {limit_s} s",
                held.as_secs_f64()
            )),
            (Some(held), Some(cancel)) if cancel < self.limit => Err(format!(
                "the stand-in engine had the run's cancel {:.1} s after the invocation was sent, before its time limit of \
                 {limit_s} s, while the stand-in engine held the prompt (it had the prompt after {:.1} s): the run did not end by \
                 its time limit",
                cancel.as_secs_f64(),
                held.as_secs_f64()
            )),
            (Some(_), Some(cancel)) if cancel >= self.limit + self.cancel_within => Err(format!(
                "the stand-in engine had the run's cancel only {:.1} s after the invocation was sent, {} s or longer after its \
                 time limit of {limit_s} s: the limit did not end the run when it passed. {slow}",
                cancel.as_secs_f64(),
                self.cancel_within.as_secs()
            )),
            (Some(_), Some(cancel)) if looks.ended_after >= cancel + self.ended_within => {
                Err(format!(
                    "the run's result came {ended:.1} s after the invocation was sent, {} s or longer after the stand-in engine had \
                 the run's cancel ({:.1} s after the invocation was sent, at its time limit of {limit_s} s): the end of the run \
                 took longer than this test lets it take. {slow}",
                    self.ended_within.as_secs(),
                    cancel.as_secs_f64()
                ))
            }
            (Some(_), Some(_)) => Ok(()),
        };
        verdict.map_err(|why| format!("{why}. {}", looks.moments()))
    }
}

/// Runs the scenario as [`run`] does and looks beside it, every 10 ms, for the stand-in's line that it holds the prompt,
/// for its line of the cancel it read and for the run's result, which the worker writes last. The signs of the open prompt and
/// of the cancel are the stand-in's own lines, not times. The clock of the looks starts before the invocation is sent, so it
/// starts before the clock of the run's time limit, which the worker starts when it takes the invocation. One look asks for the
/// result first, reads the stand-in's log next and the clock last: what a look finds is dated after the look found it, never
/// before it was there, and the result is never dated before a line of the same look.
async fn run_and_look(d: &Direct) -> Looks {
    let sent = Instant::now();
    let looks = async {
        let mut held_after = None;
        let mut cancel_after = None;
        loop {
            let ended = d.result_path().exists();
            let log = d.fake_engine_log();
            let now = sent.elapsed();
            if held_after.is_none() && log.lines().any(|l| l == PROMPT_HELD) {
                held_after = Some(now);
            }
            if cancel_after.is_none() && log.lines().any(|l| l == CANCEL_READ) {
                cancel_after = Some(now);
            }
            if ended {
                return Looks {
                    held_after,
                    cancel_after,
                    ended_after: now,
                };
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let ((), looks) = tokio::join!(run(d), looks);
    looks
}

/// A limit that passes before the prompt is sent is said in the test's own sentence. The restore of the repository takes
/// 3 s here and the limit is 1 s, so the limit passes before the run can send its prompt on any host.
#[tokio::test(flavor = "multi_thread")]
async fn b993_a_limit_that_passes_before_the_prompt_is_said_in_a_sentence_of_its_own() {
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 1,
        ..golden_opts()
    })
    .await;
    d.aws.delay_gets(
        &keys::repo_bundle_key(direct_support::RUN),
        Duration::from_secs(3),
    );
    let looks = run_and_look(&d).await;
    // TRIGGER PRESENT: the worker ended the run for its time limit, and the stand-in never had a prompt.
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedTimeout);
    assert!(
        d.prompts_received().is_empty(),
        "{:?}",
        d.prompts_received()
    );
    let why = Deadline::with_limit(Duration::from_secs(1))
        .kept_by(&looks)
        .expect_err("a limit that passed before the prompt was taken for the deadline while a prompt is held open");
    assert!(
        why.starts_with(
            "the run's time limit of 1 s passed before the stand-in engine had the prompt"
        ),
        "{why}"
    );
}

/// A run that ends before its time limit while the stand-in holds the prompt did not end by its limit. The user's cancel
/// ends this run, as in `golden_user_cancel`; its limit of an hour is out of reach on any host. The looks find the stand-in's
/// line of the cancel it read, and the verdict refuses the run by that line: a cancel before the limit is not the limit's.
#[tokio::test(flavor = "multi_thread")]
async fn b993_a_run_that_ends_before_its_limit_with_the_prompt_held_is_not_taken_for_the_deadline()
{
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 3600,
        ..golden_opts()
    })
    .await;
    d.aws.cancel_on(EventType::TurnStarted);
    let looks = run_and_look(&d).await;
    // TRIGGER PRESENT: the stand-in had the prompt, and the run ended as the user's stop.
    assert_eq!(d.prompts_received().len(), 1);
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedByUser);
    // TRIGGER PRESENT: a look found the stand-in's line of the cancel it read, not before its line of the prompt and not after
    // the result.
    let held = looks
        .held_after
        .expect("no look found the stand-in's line of the prompt it holds");
    let cancel = looks
        .cancel_after
        .expect("no look found the stand-in's line of the cancel it read");
    assert!(
        held <= cancel && cancel <= looks.ended_after,
        "the prompt after {held:?}, the cancel after {cancel:?}, the result after {:?}",
        looks.ended_after
    );
    let why = Deadline::with_limit(Duration::from_secs(3600))
        .kept_by(&looks)
        .expect_err("a run that ended before its time limit was taken for the deadline");
    assert!(
        why.contains("before its time limit of 3600 s, while the stand-in engine held the prompt"),
        "{why}"
    );
    assert!(
        why.starts_with("the stand-in engine had the run's cancel "),
        "{why}"
    );
}

/// Issue 1169: the variable a golden run reads the goal plugin folder from on a host that has none of its own settings
/// (`agentd::direct::goal::settings::DEFAULT_PLUGIN_DIR` when it is unset).
const PLUGIN_DIR_VAR: &str = "AGENTD_GOAL_PLUGIN_DIR";

/// Issue 1169: runs `golden_reported_done` in a copy of this test program whose environment names `plugins` as the goal plugin folder
/// of the host, and asks that it passed. The golden streams are one record for every host, so a host's folder must not change them.
/// The engine user needs no such run: the rig names none (`Config::engine_user` is `None`), and no golden run reads
/// `AGENTD_ENGINE_USER`, which only `Config::from_env` reads.
fn golden_on_a_host_with(plugins: &std::path::Path) {
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        // A run that records the files compares nothing.
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "golden_reported_done",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(PLUGIN_DIR_VAR, plugins)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "golden_reported_done with {PLUGIN_DIR_VAR}={}: {:?}\n{text}",
        plugins.display(),
        out.status
    );
}

/// Issue 1169: a host that has the worker image's goal plugin folder (a ham session) reads the recorded stream. In such a
/// session 13 of the 19 tests of this file failed, at the first line the goal module writes
/// (`direct turn goal loop: command evidence off: the engine has no user of its own`).
#[test]
fn golden_host_with_the_image_plugin_folder_reads_the_recorded_stream() {
    let plugins = common::plugin_folder();
    // TRIGGER PRESENT: read from the environment, this folder turns the goal module on.
    let settings = agentd::direct::goal::settings::GoalSettings::from_lookup(&|k| {
        (k == PLUGIN_DIR_VAR).then(|| plugins.display().to_string())
    });
    assert!(
        agentd::direct::goal::GoalHook::for_engine("cline", settings).is_some(),
        "the folder {} does not turn the goal module on",
        plugins.display()
    );
    golden_on_a_host_with(&plugins);
}

/// Issue 1169: a host without a goal plugin folder (a build host) reads the recorded stream.
#[test]
fn golden_host_without_a_plugin_folder_reads_the_recorded_stream() {
    let empty = common::scratch("no-plugins");
    golden_on_a_host_with(&empty);
}

/// Issue 1169: a folder like the one the report of a run gives its test steps as `TMPDIR` (`direct::report`: `<data>/report-<ULID>/tmp`
/// below the run's data folder), made below this host's own `TMPDIR` and padded to the 91 bytes of the folder that reproduced the
/// report's failure in a ham session, so it is as long on a host whose `TMPDIR` is short. The clean-checkout report of head
/// 5c90c901dfce ran this file there and 18 of 22 tests failed: the first line of `golden_nudge` that differed was `direct turn commit secret scan not run:
/// this session saves no copies, so the commit holds every file`, and the limit test ended `StoppedSetupFailed`.
fn report_tmpdir() -> PathBuf {
    const REPORT_TMPDIR_BYTES: usize = 91;
    let tail = "report-01M95ABCDEFGHJKMNPQRSTVWXY/tmp";
    let base = std::env::temp_dir();
    let short = base.join(tail).as_os_str().len();
    let tmp = if short >= REPORT_TMPDIR_BYTES {
        base.join(tail)
    } else {
        // One folder name fills the difference (and the separator it adds).
        let pad = "p".repeat((REPORT_TMPDIR_BYTES - short).max(2) - 1);
        base.join(pad).join(tail)
    };
    std::fs::create_dir_all(&tmp).unwrap();
    tmp
}

/// Issue 1169: a golden run on the host of a clean-checkout report (its `TMPDIR` is [`report_tmpdir`]) reads the recorded stream. The
/// child test process gets the report's `TMPDIR` and nothing else changed, so what a golden run takes from that host is what the
/// rig derives from `TMPDIR`.
#[test]
fn golden_host_with_the_report_tmpdir_reads_the_recorded_stream() {
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        return;
    }
    let tmp = report_tmpdir();
    // TRIGGER PRESENT: below this folder the runtime folder of the rig before this change (`dd<pid>-<n>-<suffix>`) would put the
    // credential socket at a path longer than the 107 bytes a unix socket path holds.
    let old_socket = tmp.join("dd4194304-0-fffff").join("creds.sock");
    assert!(
        old_socket.as_os_str().len() > direct_support::SOCKET_PATH_MAX,
        "{} fits a unix socket path",
        old_socket.display()
    );
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "golden_reported_done",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("TMPDIR", &tmp)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "golden_reported_done with TMPDIR={}: {:?}\n{text}",
        tmp.display(),
        out.status
    );
}

/// Issue 1169: what a golden run is given of its host. Its goal settings name an empty plugin folder of its own, so the goal module
/// is not in the run whatever the machine has, and it names no engine user.
#[tokio::test(flavor = "multi_thread")]
async fn golden_runs_name_an_empty_plugin_folder_and_no_engine_user() {
    let d = Direct::start(golden_opts()).await;
    let goal = d
        .app
        .goal_settings
        .get()
        .expect("a golden run takes the goal settings of its host from the test");
    assert!(goal.plugin_dir.is_dir(), "{}", goal.plugin_dir.display());
    assert_eq!(
        std::fs::read_dir(&goal.plugin_dir).unwrap().count(),
        0,
        "{}",
        goal.plugin_dir.display()
    );
    assert!(
        agentd::direct::goal::GoalHook::for_engine("cline", goal.clone()).is_none(),
        "the goal module is not in a golden run"
    );
    assert_eq!(d.app.cfg.engine_user, None);
}

/// Issue 1169: a golden run names no secret scanner of the end commit, whatever the machine has. The rig's default is the worker
/// image's path (`agentd::leave_out::DEFAULT_GITLEAKS_BIN`), which a ham session and the host of a clean-checkout report have and a
/// build host has not; none of the recorded streams holds a line of that scan. Its credential socket fits a unix socket path.
#[tokio::test(flavor = "multi_thread")]
async fn golden_runs_name_no_scanner_of_the_end_commit() {
    let d = Direct::start(golden_opts()).await;
    assert_eq!(
        d.app.cfg.direct.gitleaks_bin, None,
        "a golden run reads the host's scanner"
    );
    let socket = d.app.cfg.runtime_dir.join("creds.sock");
    assert!(
        socket.as_os_str().len() <= direct_support::SOCKET_PATH_MAX,
        "{} is longer than a unix socket path may be",
        socket.display()
    );
}

/// A run that ends before its time limit and before its prompt did not end by its limit either, and its sentence does not
/// name the host. The setup of this run fails, as in `golden_setup_failed`.
#[tokio::test(flavor = "multi_thread")]
async fn b993_a_run_that_ends_before_its_limit_and_before_its_prompt_is_not_laid_on_the_host() {
    let d = Direct::start(Opts {
        tamper_request: true,
        timeout_s: 3600,
        ..golden_opts()
    })
    .await;
    let looks = run_and_look(&d).await;
    // TRIGGER PRESENT: the stand-in never had a prompt.
    assert!(
        d.prompts_received().is_empty(),
        "{:?}",
        d.prompts_received()
    );
    let why = Deadline::with_limit(Duration::from_secs(3600))
        .kept_by(&looks)
        .expect_err("a run that ended before its prompt was taken for the deadline");
    assert!(
        why.contains(
            "before its time limit of 3600 s, and the stand-in engine never had the prompt"
        ),
        "{why}"
    );
    assert!(!why.contains("host"), "{why}");
}

/// Of what the looks can see, only a run whose stand-in had the prompt early enough before the limit, had the run's cancel
/// at the limit or soon after it and not before it, and whose result came soon enough after that cancel is the deadline while a
/// prompt is held open. Every other row is refused, each in its own words, and each refusal ends with the three moments the
/// looks saw, so that a red run can be read whole. The bounds here are 35 s before a limit of 100 s, 25 s after it for the cancel
/// and 55 s after the cancel for the result. Every row is tried, and a row that goes wrong is named. A cancel that a look found
/// 20 s after the limit passes here: on the real clock a late limit cannot be told from a slow host inside that bound, and the
/// exact moment of the limit is held on a clock that the test moves (`tests/b993_limit_moment.rs`).
#[test]
fn b993_only_a_prompt_held_in_time_and_an_end_at_the_limit_pass() {
    let s = Duration::from_secs;
    let deadline = Deadline {
        limit: s(100),
        held_before: s(35),
        cancel_within: s(25),
        ended_within: s(55),
    };
    let verdict = |held: Option<u64>, cancel: Option<u64>, ended: u64| {
        deadline.kept_by(&Looks {
            held_after: held.map(s),
            cancel_after: cancel.map(s),
            ended_after: s(ended),
        })
    };
    // A row: its name, the prompt, the cancel, the result, the words of the refusal (`None` for a run that passes).
    type Row = (
        &'static str,
        Option<u64>,
        Option<u64>,
        u64,
        Option<&'static str>,
    );
    let rows: [Row; 23] = [
        ("a right run on a calm host", Some(0), Some(100), 100, None),
        (
            "a right run at each of the three bounds",
            Some(65),
            Some(124),
            178,
            None,
        ),
        (
            "a right run whose end is counted from the cancel a look found late, not from the limit",
            Some(1),
            Some(120),
            174,
            None,
        ),
        (
            "the limit before the prompt",
            None,
            None,
            100,
            Some("passed before the stand-in engine had the prompt"),
        ),
        (
            "the limit before the prompt, a cancel with no prompt open",
            None,
            Some(100),
            300,
            Some("passed before the stand-in engine had the prompt"),
        ),
        (
            "an end before the limit and before the prompt",
            None,
            None,
            99,
            Some("and the stand-in engine never had the prompt"),
        ),
        (
            "the prompt one second too late before the limit",
            Some(66),
            Some(100),
            101,
            Some("had the prompt only 66.0 s after the invocation was sent, less than 35 s before"),
        ),
        (
            "the prompt at the limit",
            Some(100),
            Some(100),
            101,
            Some(
                "had the prompt only 100.0 s after the invocation was sent, less than 35 s before",
            ),
        ),
        (
            "the prompt too late and the end before the limit",
            Some(66),
            Some(98),
            99,
            Some("had the prompt only 66.0 s after the invocation was sent, less than 35 s before"),
        ),
        (
            "the held run with no cancel, ended before the limit",
            Some(1),
            None,
            99,
            Some("and the stand-in engine never had a cancel"),
        ),
        (
            "the held run with no cancel, ended after the limit",
            Some(1),
            None,
            101,
            Some("and the stand-in engine never had a cancel"),
        ),
        (
            "the held run with no cancel, the prompt at its bound",
            Some(65),
            None,
            124,
            Some("and the stand-in engine never had a cancel"),
        ),
        (
            "the cancel before the limit, the end before it",
            Some(1),
            Some(98),
            99,
            Some(
                "had the run's cancel 98.0 s after the invocation was sent, before its time limit of 100 s, while the stand-in engine held the prompt",
            ),
        ),
        (
            "the cancel ten seconds before the limit, the end after it",
            Some(1),
            Some(90),
            110,
            Some(
                "had the run's cancel 90.0 s after the invocation was sent, before its time limit of 100 s, while the stand-in engine held the prompt",
            ),
        ),
        (
            "the cancel one second before the limit, the prompt at its bound",
            Some(65),
            Some(99),
            100,
            Some(
                "had the run's cancel 99.0 s after the invocation was sent, before its time limit of 100 s, while the stand-in engine held the prompt",
            ),
        ),
        (
            "the cancel at its late bound",
            Some(1),
            Some(125),
            126,
            Some(
                "had the run's cancel only 125.0 s after the invocation was sent, 25 s or longer after its time limit of 100 s",
            ),
        ),
        (
            "a cancel twenty seconds late, inside the bound of a slow host, passes on the real clock",
            Some(1),
            Some(120),
            121,
            None,
        ),
        (
            "the cancel thirty seconds late",
            Some(1),
            Some(130),
            131,
            Some(
                "had the run's cancel only 130.0 s after the invocation was sent, 25 s or longer after its time limit of 100 s",
            ),
        ),
        (
            "the cancel late and the end late after it",
            Some(65),
            Some(160),
            400,
            Some(
                "had the run's cancel only 160.0 s after the invocation was sent, 25 s or longer after its time limit of 100 s",
            ),
        ),
        (
            "the end at its bound after a cancel at the limit",
            Some(1),
            Some(100),
            155,
            Some(
                "55 s or longer after the stand-in engine had the run's cancel (100.0 s after the invocation was sent",
            ),
        ),
        (
            "the end at its bound after a cancel a look found late",
            Some(65),
            Some(124),
            179,
            Some(
                "55 s or longer after the stand-in engine had the run's cancel (124.0 s after the invocation was sent",
            ),
        ),
        (
            "the end long after the cancel",
            Some(65),
            Some(100),
            400,
            Some(
                "the run's result came 400.0 s after the invocation was sent, 55 s or longer after the stand-in engine had the run's cancel",
            ),
        ),
        (
            "the end before the limit after a cancel before it, long apart",
            Some(1),
            Some(40),
            99,
            Some(
                "had the run's cancel 40.0 s after the invocation was sent, before its time limit of 100 s",
            ),
        ),
    ];
    // Every refusal ends with the three moments the looks saw, in seconds after the invocation was sent.
    let moment = |at: Option<u64>| at.map_or_else(|| "none".to_string(), |at| format!("{at}.00"));
    let mut wrong = Vec::new();
    for (row, held, cancel, ended, want) in rows {
        let moments = format!(
            ". The looks saw, in seconds after the invocation was sent: prompt {}, cancel {}, result {ended}.00",
            moment(held),
            moment(cancel)
        );
        match (want, verdict(held, cancel, ended)) {
            (None, Ok(())) => {}
            (Some(words), Err(why)) if why.contains(words) && why.ends_with(&moments) => {}
            (want, got) => wrong.push(format!(
                "ROW {row}: wanted {want:?} and at its end {moments:?}, the verdict was {got:?}"
            )),
        }
    }
    // The bounds that `golden_deadline` itself runs with, each from the measured figures: the limit of 95 s; one flush period
    // of the transcript and 5 s before the limit for the prompt; 25 s after the limit for the cancel; 55 s after the cancel for
    // the result.
    let with = Deadline::with_limit(s(100));
    let flush = Settings::from_env().flush_every;
    for (bound, is, want) in [
        (
            "the run's time limit",
            s(u64::from(DEADLINE_LIMIT_S)),
            s(95),
        ),
        (
            "the prompt before the limit",
            with.held_before,
            flush + s(5),
        ),
        ("the cancel after the limit", with.cancel_within, s(25)),
        ("the result after the cancel", with.ended_within, s(55)),
    ] {
        if is != want {
            wrong.push(format!("BOUND {bound}: wanted {want:?}, it is {is:?}"));
        }
    }
    // What those bounds pass and refuse: a cancel that a look found 10 s or 24 s after the limit passes, one found 25 s or 30 s
    // after it is refused; a result 54 s after the cancel passes, one 55 s after it is refused.
    let real = |cancel: u64, ended: u64| {
        with.kept_by(&Looks {
            held_after: Some(s(1)),
            cancel_after: Some(s(cancel)),
            ended_after: s(ended),
        })
    };
    for (cancel, ended, want) in [
        (100, 101, None),
        (110, 111, None),
        (124, 178, None),
        (
            125,
            126,
            Some("25 s or longer after its time limit of 100 s: the limit did not end the run"),
        ),
        (
            130,
            131,
            Some("25 s or longer after its time limit of 100 s: the limit did not end the run"),
        ),
        (
            100,
            155,
            Some("55 s or longer after the stand-in engine had the run's cancel"),
        ),
    ] {
        match (want, real(cancel, ended)) {
            (None, Ok(())) => {}
            (Some(words), Err(why)) if why.contains(words) => {}
            (want, got) => wrong.push(format!(
                "BOUNDS OF THE RUN, the cancel {cancel} s and the result {ended} s after the invocation was sent: wanted \
                 {want:?}, the verdict was {got:?}"
            )),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// [`golden_deadline`] asks the verdict before it compares the document. Its own steps ([`deadline_stream`]) on a run that
/// the user's cancel ends while the stand-in holds the prompt, under a limit of an hour, end with the verdict's sentence. Without
/// the verdict the steps would end with the comparison's words, "golden deadline differs", and this test would fail. A worker that
/// ended the run of `golden_deadline` before its limit, with the prompt held and the transcript's first chunk stored, writes the
/// recorded document: only the verdict refuses that run.
#[tokio::test(flavor = "multi_thread")]
#[should_panic(
    expected = "before its time limit of 3600 s, while the stand-in engine held the prompt"
)]
async fn b993_the_steps_of_golden_deadline_refuse_a_run_that_ended_before_its_limit() {
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 3600,
        ..golden_opts()
    })
    .await;
    d.aws.cancel_on(EventType::TurnStarted);
    deadline_stream(&d, 3600).await;
}
