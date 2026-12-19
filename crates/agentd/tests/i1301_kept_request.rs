//! Issue 1301: a run keeps its request readable after the engine compacts the conversation.
//!
//! A run that started with a long prompt worked for hours through the engine's compactions and then ended blocked on "the wording of
//! the follow-ups is not available in this session". The prompt was nowhere the engine could read it again: agentd wrote `task.md`
//! (the prompt, byte for byte) into the context directory only for a later session (`driver.rs` `fresh_spec`, `slice.rs`
//! `first_prompt`), and no prompt of the first session named that directory.
//!
//! These tests hold the first session to the same: the context directory (outside the work tree, files 0644) holds the prompt byte for
//! byte and the record of a delivered message from the first session on; the engine gets the path in its environment and, with the
//! stage's line on, in one line of its first prompt; after an answer that reports a compaction the next prompt agentd writes names the
//! file; and no delivered commit and no copy of the work holds these files. The guards are green at the base too: a run with no
//! compaction sends the prompts it sends today apart from the path line, and a later session's first prompt is as before.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::driver::{
    InputWiring, NoProbe, NoRespawn, Nudge, PromptPlan, run_direct_stages,
};
use agentd::direct::hooks::{DirectHook, Event, Hooks, TurnEnd, TurnVote};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use agentd::direct::messages::earlier;
use agentd::direct::messages::{Message, Mode};
use agentd::direct::retry::RetryPolicy;
use agentd::events::EventRecorder;
use common::git;
use direct_messages_world::*;
use direct_support::{BUCKET, Direct, Opts, PROMPT, RUN, checkout_of_copy};
use harness_protocol::direct::{DirectSlice, s3 as keys};
use harness_protocol::runtime::{RepoSource, TurnOutcome};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

/// The stage setting of the line in the first prompt. The test rig switches it off, so every other test's first prompt is byte for byte
/// what it was; these tests switch it on for a real `agentd serve`.
const LINE_ON: (&str, &str) = ("AGENTD_DIRECT_TASK_LINE", "on");

/// The engine variable that names the kept prompt.
const TASK_VAR: &str = "HAMH_TASK_FILE";

/// A long prompt with what a byte-for-byte copy must keep: line ends of both kinds, tabs, trailing blanks, non-ASCII, no last newline.
fn long_prompt() -> String {
    let mut p = String::from(
        "Add a percent_change(a, b) function with tests.\r\n\tFollow-ups (\u{e9}\u{1F600}):  \n",
    );
    for i in 1..=40 {
        p.push_str(&format!(
            "H{i}. In src/calc.py keep line {i} as it is and add test {i} in tests/test_calc.py.\n"
        ));
    }
    p.push_str("last line without a newline");
    p
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn env_of(d: &Direct, name: &str) -> Option<String> {
    d.engine_probe()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")))
        .map(str::to_string)
}

fn task_file(d: &Direct) -> PathBuf {
    d.agent_data().join("context").join("task.md")
}

fn line_on() -> Opts {
    Opts {
        agentd_env: vec![(LINE_ON.0, LINE_ON.1.to_string())],
        ..Opts::default()
    }
}

/// The files a clone of the delivered bundle tracks on the run's branch.
fn tracked_in_bundle(bundle: &Path, into: &Path) -> String {
    git(
        into.parent().unwrap(),
        &[
            "clone",
            "-q",
            "-b",
            &format!("harness/{RUN}/direct"),
            bundle.to_str().unwrap(),
            into.to_str().unwrap(),
        ],
    );
    git(into, &["ls-files"])
}

/// The names of the entries of a zip file, read from its central directory (no zip library: the crate has none, and a dependency of
/// its own would change `Cargo.lock`). A file `git archive` writes for a small tree has no ZIP64 records.
fn zip_entries(path: &Path) -> Vec<String> {
    let data = std::fs::read(path).unwrap();
    let u16_at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]) as usize;
    let u32_at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize;
    let end = (0..=data.len() - 22)
        .rev()
        .find(|&i| data[i..i + 4] == *b"PK\x05\x06")
        .expect("the end of the central directory");
    let (count, mut at) = (u16_at(end + 10), u32_at(end + 16));
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        assert_eq!(
            &data[at..at + 4],
            b"PK\x01\x02",
            "a central directory entry"
        );
        let (name, extra, comment) = (u16_at(at + 28), u16_at(at + 30), u16_at(at + 32));
        names.push(String::from_utf8(data[at + 46..at + 46 + name].to_vec()).unwrap());
        at += 46 + name + extra + comment;
    }
    names
}

/// The prompt with every paragraph that names `path` left out: what the first prompt is without the harness's line.
fn without_paragraphs_naming(prompt: &str, path: &str) -> String {
    prompt
        .split("\n\n")
        .filter(|p| !p.contains(path))
        .collect::<Vec<_>>()
        .join("\n\n")
}

// ---- the first session: the file, the variable, the line ------------------------------------------------------------------------

/// The first session of a run (a real `agentd serve` with the stage's line on): the context directory holds the prompt byte for byte,
/// with mode 0644, outside the work tree; the engine's environment names the file; the first prompt names the path.
#[tokio::test(flavor = "multi_thread")]
async fn i1301_the_first_session_keeps_the_prompt_and_names_its_path() {
    let prompt = long_prompt();
    let d = Direct::start_process(Opts {
        prompt: prompt.clone(),
        ..line_on()
    })
    .await;
    let (_, resp) = d.invoke().await;
    let file = task_file(&d);
    assert!(
        file.is_file(),
        "the first session wrote no {}: {resp:?}",
        file.display()
    );
    assert_eq!(
        std::fs::read(&file).unwrap(),
        prompt.as_bytes(),
        "the prompt, byte for byte"
    );
    assert_eq!(mode(&file), 0o644);
    assert_eq!(mode(file.parent().unwrap()), 0o755);
    assert!(!file.starts_with(d.worktree()), "outside the work tree");
    assert!(!d.worktree().join("task.md").exists());
    let shown = file.display().to_string();
    assert_eq!(
        env_of(&d, TASK_VAR).as_deref(),
        Some(shown.as_str()),
        "the engine's environment names the file"
    );
    let prompts = d.prompts_received();
    assert!(!prompts.is_empty(), "no prompt reached the engine");
    assert!(
        prompts[0].contains(&shown),
        "the first prompt names the path:\n{}",
        prompts[0]
    );
    assert!(
        prompts[0].ends_with(&prompt),
        "the user's text follows as typed"
    );
}

/// A guard, green at the base too: the first prompt with the line on is today's first prompt with the paragraph that names the file
/// left out, and the rig's run (the line off) sends today's prompt byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn i1301_the_first_prompt_is_todays_apart_from_the_path_line() {
    let today = Direct::start_process(Opts::default()).await;
    today.invoke().await;
    let with_line = Direct::start_process(line_on()).await;
    with_line.invoke().await;
    let file = task_file(&with_line).display().to_string();
    let rest: Vec<String> = with_line
        .prompts_received()
        .iter()
        .map(|p| without_paragraphs_naming(p, &file))
        .collect();
    assert_eq!(rest, today.prompts_received());
    assert_eq!(today.prompts_received(), [PROMPT.to_string()]);
}

/// The first session with a message the user sent: the context directory holds the prompt and the record of the delivered message.
#[tokio::test(flavor = "multi_thread")]
async fn i1301_the_first_session_keeps_a_delivered_message_beside_the_prompt() {
    let task = directive(r#"{"work_ms": 100}"#);
    let said = "Also keep the red record of the failing test.";
    let w = World::start(&task, &[], quick(), &pid_dir()).await;
    w.store
        .accept(Message {
            id: "m1".into(),
            text: said.into(),
            mode: Mode::Next,
            epoch: String::new(),
            seq: 0,
        })
        .unwrap();
    let run = w.run();
    w.pump();
    run.await.unwrap();
    let context = w.d.agent_data().join("context");
    assert_eq!(
        std::fs::read_to_string(context.join("task.md"))
            .ok()
            .as_deref(),
        Some(task.as_str()),
        "the prompt, byte for byte, in the first session"
    );
    let kept = earlier::read_in(&context);
    assert!(kept.messages.iter().any(|m| m.text == said), "{kept:?}");
    assert_eq!(mode(&context.join(earlier::FILE)), 0o644);
    assert!(!context.starts_with(w.d.worktree()));
}

/// The delivered commit, the copy of the end and the zip's `src/` made from that commit hold none of the files of the context directory,
/// which holds the prompt; the pull request is made from that commit too.
#[tokio::test(flavor = "multi_thread")]
async fn i1301_no_commit_and_no_copy_holds_the_kept_files() {
    let d = Direct::start(Opts {
        snapshot_every_s: Some(0),
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    assert!(
        task_file(&d).is_file(),
        "the first session keeps the prompt"
    );
    let bundle = d.bundle_file().expect("the bundle of the end");
    let tracked = tracked_in_bundle(&bundle, &d.dir.join("i1301-delivered"));
    let copy = checkout_of_copy(
        &d.aws,
        &d.dir,
        &keys::snapshot_bundle_key(RUN),
        "i1301-copy",
    );
    let copied = git(&copy, &["ls-files"]);
    // The zip's `src/` as the packager makes it (`crates/delivery/src/git.rs`, `archive_zip`: `git archive --format=zip` of the head under
    // `<top>/src/`); its `repo.bundle` is the delivered bundle read above. The other entries (EVIDENCE.md, `evidence/`, the manifest) are
    // the delivery crate's renderings of the summary, which this crate's tests do not build.
    let delivered = d.dir.join("i1301-delivered");
    let zip = d.dir.join("i1301-src.zip");
    git(
        &delivered,
        &[
            "archive",
            "--format=zip",
            "--prefix=top/src/",
            &format!("--output={}", zip.display()),
            "HEAD",
        ],
    );
    let zipped = zip_entries(&zip).join("\n");
    for (what, files) in [
        ("the delivered commit", &tracked),
        ("the copy", &copied),
        ("the zip", &zipped),
    ] {
        assert!(files.contains("src/calc.py"), "{what}: {files}");
        for kept in ["task.md", earlier::FILE, "fresh-session-"] {
            assert!(!files.contains(kept), "{what} holds {kept}: {files}");
        }
    }
}

/// A second slice of the run, from the bundle of the first, in a rig made by `start`.
async fn second_slice(d2: &mut Direct, bundle: Vec<u8>, base: &str, head: &str) {
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base.to_string()),
        restore_head: Some(head.to_string()),
        sessions_before: Some(1),
        brief: Some("The first slice wrote work.txt.".to_string()),
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    d2.invoke().await;
}

/// A guard, green at the base too: the first prompt of a later machine (a slice after the first) is the harness's prompt of a later
/// session, the same with the line on as with it off, and names the task file in its own words as before.
#[tokio::test(flavor = "multi_thread")]
async fn i1301_a_later_session_gets_its_first_prompt_as_before() {
    let d1 = Direct::start(Opts::default()).await;
    let (_, resp) = d1.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d1.summary();
    let (base, head) = (s.git.base_sha.unwrap(), s.git.head_sha.unwrap());
    let bundle = d1.aws.get(&keys::bundle_key(RUN)).unwrap();
    let mut off = Direct::start_process(Opts::default()).await;
    second_slice(&mut off, bundle.clone(), &base, &head).await;
    let mut on = Direct::start_process(line_on()).await;
    second_slice(&mut on, bundle, &base, &head).await;
    let shown = |d: &Direct| {
        d.prompts_received()
            .iter()
            .map(|p| p.replace(&d.dir.display().to_string(), "<DIR>"))
            .collect::<Vec<_>>()
    };
    let (off_prompts, on_prompts) = (shown(&off), shown(&on));
    assert!(!on_prompts.is_empty());
    assert_eq!(
        on_prompts, off_prompts,
        "the line is the first session's alone"
    );
    let file = task_file(&on).display().to_string();
    assert!(
        on.prompts_received()[0].contains(&format!("and the full task in {file}")),
        "{}",
        on_prompts[0]
    );
    assert!(!on_prompts[0].contains(TASK_VAR), "{}", on_prompts[0]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), PROMPT);
}

// ---- after a compaction: the real driver and a scripted engine ------------------------------------------------------------------

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const TASK: &str = "Add percent_change\nwith tests\nH11. keep the follow-up wording\n";
const NUDGE: &str = "Go on.";
const FOLLOW_UP: &str = "Continue working toward the goal. Run the checks of the goal card again.";

/// The answer of a prompt in which the engine compacted the conversation once (the data of issue 1289's run).
fn compacted() -> Value {
    json!({
        "stopReason": "end_turn",
        "usage": {"inputTokens": 1200, "outputTokens": 300},
        "_meta": {"harness": {
            "compactions": [{"mode": "auto", "tokensBefore": 83_795, "tokensAfter": 40_236, "messagesBefore": 89, "messagesAfter": 34}],
            "compaction": {"enabled": true, "strategy": "agentic", "thresholdRatio": 0.1, "windowTokens": 920_000}
        }}
    })
}

fn plain() -> Value {
    json!({"stopReason": "end_turn", "usage": {"inputTokens": 1200, "outputTokens": 300}})
}

type Received = Arc<Mutex<Vec<Value>>>;

/// One engine process with one session: `answers` holds the result of each `session/prompt` in order (then plain answers); each
/// prompt is answered with one message chunk before its result.
fn spawn_engine(
    answers: Vec<Value>,
) -> (tokio::io::DuplexStream, tokio::io::DuplexStream, Received) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let received: Received = Arc::default();
    let seen = received.clone();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            seen.lock().unwrap().push(msg.clone());
            let _ = tx.send(msg);
        }
    });
    tokio::spawn(async move {
        let mut n = 0usize;
        while let Some(msg) = rx.recv().await {
            let id = msg.get("id").cloned();
            let reply = |result: Value| {
                format!(
                    "{}\n",
                    json!({"jsonrpc": "2.0", "id": id, "result": result})
                )
            };
            let lines = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => reply(json!({"protocolVersion": 1})),
                "session/new" => reply(
                    json!({"sessionId": "s-1", "configOptions": [{"id": "model", "currentValue": MODEL, "options": []}]}),
                ),
                "session/prompt" => {
                    let result = answers.get(n).cloned().unwrap_or_else(plain);
                    n += 1;
                    let said = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1",
                        "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "I made a start."}}}});
                    format!("{said}\n{}", reply(result))
                }
                _ => continue,
            };
            out.write_all(lines.as_bytes()).await.unwrap();
            out.flush().await.unwrap();
        }
    });
    (client_r, client_w, received)
}

struct NoTree;

impl TreeSource for NoTree {
    fn changed_files(
        &self,
        _limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<ChangedFiles>> + Send + '_>>
    {
        Box::pin(async { None })
    }
}

struct Source;

impl DigestSource for Source {
    fn gather(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = DigestSources> + Send + '_>> {
        Box::pin(async {
            DigestSources {
                task: TASK.to_string(),
                ..DigestSources::default()
            }
        })
    }
}

/// A module that votes one follow-up prompt of its own at the first turn end (as the goal loop votes its continuation) and keeps the
/// text of every prompt it is told was sent.
#[derive(Default)]
struct OneFollowUp {
    voted: AtomicBool,
    sent: Mutex<Vec<String>>,
}

impl DirectHook for OneFollowUp {
    fn name(&self) -> &'static str {
        "follow-up"
    }

    fn on_event(&self, event: &Event<'_>) {
        if let Event::PromptSent(p) = event {
            self.sent.lock().unwrap().push(p.text.to_string());
        }
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if self.voted.swap(true, Ordering::SeqCst) {
                TurnVote::Done
            } else {
                TurnVote::Prompt(FOLLOW_UP.to_string())
            }
        })
    }
}

struct Ran {
    prompts: Vec<String>,
    task: PathBuf,
}

/// One session of the stage loop: the real driver, the scripted engine, the run's context directory with `task.md` in it, and either
/// the nudge (once) or `module` for the follow-up.
async fn run_session(answers: Vec<Value>, module: Option<Arc<OneFollowUp>>) -> Ran {
    let (r, w, received) = spawn_engine(answers);
    let rec = EventRecorder::new("run1", "direct");
    let activity = Activity::new();
    let mut client = AcpClient::new(r, w).with_activity(activity.clone());
    let data = common::scratch("i1301-stage");
    let context = ContextDir::create(&data).unwrap();
    let task = context.write_task(TASK).unwrap();
    let plan = PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: TASK.into(),
        nudge: module.is_none().then(|| Nudge {
            text: NUDGE.into(),
            max: 1,
        }),
        cancel: None,
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    };
    let (_tx, instructions) = mpsc::channel(4);
    let (_cancel_tx, cancel) = watch::channel(false);
    let wiring = InputWiring {
        policy: InputPolicy {
            wait: Duration::ZERO,
            max_requests: 0,
            margin: Duration::from_secs(900),
            min_window: Duration::from_secs(300),
            max_auto_sessions: 0,
            max_user_sessions: 0,
        },
        instructions,
        cancel,
        tree: Arc::new(NoTree),
        sources: Arc::new(Source),
        context,
        task: TASK.to_string(),
        delivery: None,
        starter: None,
        pushed: None,
        engine_label: "Cline".to_string(),
        routes: Vec::new(),
        rec: rec.clone(),
        audit: None,
        log: None,
        review: None,
        check: None,
    };
    let mut collector = DirectCollector::new(rec).with_engine("cline");
    if let Some(m) = &module {
        collector = collector.with_hooks(Hooks::new(vec![m.clone() as Arc<dyn DirectHook>]));
    }
    let _ = run_direct_stages(
        &mut client,
        &mut collector,
        &activity,
        &plan,
        &NoProbe,
        Some(wiring),
        &mut NoRespawn::new(),
    )
    .await;
    let prompts = received
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m["method"] == "session/prompt")
        .map(|m| {
            m["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    Ran { prompts, task }
}

/// After an answer that reports a compaction, the next prompt agentd writes (the nudge) names the file that holds the request and asks
/// the engine to read it again before it answers whether the work is done.
#[tokio::test(start_paused = true)]
async fn i1301_after_a_compaction_the_nudge_names_the_task_file() {
    let ran = run_session(vec![compacted(), plain()], None).await;
    assert_eq!(ran.prompts.len(), 2, "{:?}", ran.prompts);
    assert_eq!(ran.prompts[0], TASK);
    let file = ran.task.display().to_string();
    assert!(ran.prompts[1].starts_with(NUDGE), "{}", ran.prompts[1]);
    assert!(
        ran.prompts[1].contains(&file),
        "the prompt after a compaction names {file}:\n{}",
        ran.prompts[1]
    );
    assert!(
        ran.prompts[1].to_lowercase().contains("re-read"),
        "and asks to re-read it:\n{}",
        ran.prompts[1]
    );
}

/// After a compaction a module's follow-up (the goal loop's continuation) names the file on its way to the engine, and the module still
/// sees its own text, so a module that knows its prompt by its text knows it.
#[tokio::test(start_paused = true)]
async fn i1301_after_a_compaction_a_modules_follow_up_names_the_task_file() {
    let module = Arc::new(OneFollowUp::default());
    let ran = run_session(vec![compacted(), plain()], Some(module.clone())).await;
    assert_eq!(ran.prompts.len(), 2, "{:?}", ran.prompts);
    let file = ran.task.display().to_string();
    assert!(ran.prompts[1].starts_with(FOLLOW_UP), "{}", ran.prompts[1]);
    assert!(ran.prompts[1].contains(&file), "{}", ran.prompts[1]);
    assert_eq!(
        *module.sent.lock().unwrap(),
        [TASK.to_string(), FOLLOW_UP.to_string()],
        "the modules see the prompts as they were asked"
    );
}

/// A guard, green at the base too: with no compaction the nudge and a module's follow-up go out as they do today, and a compaction in
/// the last answer adds nothing to a prompt that is never sent.
#[tokio::test(start_paused = true)]
async fn i1301_without_a_compaction_the_prompts_are_todays() {
    let ran = run_session(vec![plain(), plain()], None).await;
    assert_eq!(ran.prompts, [TASK.to_string(), NUDGE.to_string()]);
    let module = Arc::new(OneFollowUp::default());
    let ran = run_session(vec![plain(), compacted()], Some(module)).await;
    assert_eq!(ran.prompts, [TASK.to_string(), FOLLOW_UP.to_string()]);
}

/// Issue 1301: `user-messages.json` is written only once a message of the user is delivered (`messages/earlier.rs`), so a
/// text that named it as there pointed the engine of a run with no `ham say` at a file that does not exist. Both texts name it as there
/// only when there are any messages, and the run with no message has no such file when the note goes out.
#[tokio::test(start_paused = true)]
async fn d1301fix_the_texts_name_the_messages_file_only_when_there_are_any() {
    let when = format!("{} beside it when there are any", earlier::FILE);
    let task = Path::new("/agent-data/context/task.md");
    for (what, text) in [
        (
            "the first prompt's line",
            agentd::direct::kept_request::first_prompt_line(task),
        ),
        (
            "the note after a compaction",
            agentd::direct::kept_request::after_compaction_note(task),
        ),
    ] {
        assert!(text.contains(&when), "{what}: {text}");
        assert!(text.contains("any messages the user"), "{what}: {text}");
    }
    let ran = run_session(vec![compacted(), plain()], None).await;
    assert!(
        !ran.task.parent().unwrap().join(earlier::FILE).exists(),
        "no message was delivered, so there is no record"
    );
    assert!(ran.prompts[1].contains(&when), "{}", ran.prompts[1]);
}
