//! Issue 1439, second part: what the harness remembers and compares.
//!
//! * a new session and a compaction of the conversation leave an engine that knows nothing of what it read, so the same reads count again, for
//!   at most five such starts between two changed files; the count of rounds with nothing new goes on in the new session;
//! * a repository that ignores the folder of the records has a fingerprint like any other, so a circle ends there too.
//!
//! The runs are whole runs; the loop agentd drives replays turns the tests write, and the comparison of the tree runs real git.
#![allow(clippy::unwrap_used)]

use crate::common::{self, git, scratch};
use crate::direct_support::{Direct, Opts};
use crate::i1439_circles_end::{NOTHING, about, ends, stop_of, word};
use crate::i1439_rounds_that_read::{
    NONCE, drive, events, leak, listing, plugin_scenario, round, run, shell, writes,
};
use agentd::direct::goal::news::Reader;
use agentd::direct::goal::tree::TreeFp;
use agentd::direct::goal::watch::WireTools;
use agentd::engine::tools::TitleStyle;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

// ---- a loop agentd drives, from turns a test writes ---------------------------------------------------------------------------------

/// One turn: the updates of the engine, its message and the `_meta` of its answer.
#[derive(Clone, Default)]
pub struct Turn {
    updates: Vec<Value>,
    text: String,
    meta: Option<Value>,
}

/// A turn that runs `command`, which prints `printed`.
pub fn turn(command: &str, printed: &str) -> Turn {
    let updates = vec![
        json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "shell", "name": "shell", "kind": "execute", "status": "pending", "rawInput": {}}),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "title": command, "kind": "execute", "status": "in_progress", "rawInput": {"command": command}}),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": printed}}]}),
    ];
    Turn {
        updates,
        text: "I looked at the parser.".to_string(),
        meta: None,
    }
}

fn read(file: usize) -> Turn {
    turn(&format!("cat src/part_{file}.py"), &listing(file))
}

/// A turn that prints its own words: never anything new.
fn echo(n: usize) -> Turn {
    let words = format!("looking {} again", word(n, 3));
    turn(&format!("echo {words}"), &words)
}

/// A turn with no tool call.
pub fn text_only(words: &str) -> Turn {
    Turn {
        text: words.to_string(),
        ..Turn::default()
    }
}

pub fn claim() -> Turn {
    Turn {
        text: format!("Every check passes.\nGOAL COMPLETE {NONCE}: the parser is explained"),
        ..Turn::default()
    }
}

/// Writes the turns as a scenario of the fake engine whose session is `session`.
pub fn driven(label: &str, session: &str, turns: &[Turn]) -> PathBuf {
    let dir = scratch(label);
    let from = common::repo_root()
        .join("fixtures/engines/fake-acp/transcripts/direct/oc_goal_idle_rounds/handshake.jsonl");
    let handshake = std::fs::read_to_string(from).unwrap();
    std::fs::write(
        dir.join("handshake.jsonl"),
        handshake.replace("fake-session-0001", session),
    )
    .unwrap();
    for (i, t) in turns.iter().enumerate() {
        let id = i + 3;
        let line =
            |from: &str, message: Value| json!({"direction": from, "message": message}).to_string();
        let ask = json!({"id": id, "jsonrpc": "2.0", "method": "session/prompt",
            "params": {"prompt": [{"text": "<prompt>", "type": "text"}], "sessionId": session}});
        let words = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t.text}});
        let mut lines = vec![line("client", ask)];
        for mut u in t.updates.iter().cloned().chain([words]) {
            if u.get("toolCallId").is_some() {
                u["toolCallId"] = json!(format!("{session}-call-{id}"));
            }
            lines.push(line(
                "agent",
                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": u}}),
            ));
        }
        let mut result = json!({"stopReason": "end_turn"});
        if let Some(meta) = &t.meta {
            result["_meta"] = meta.clone();
        }
        lines.push(line(
            "agent",
            json!({"id": id, "jsonrpc": "2.0", "result": result}),
        ));
        std::fs::write(
            dir.join(format!("turn-{:02}.jsonl", i + 1)),
            lines.join("\n") + "\n",
        )
        .unwrap();
    }
    dir
}

/// A run whose engine ends after the turns of `first`; the harness goes on in a new session, which replays `second`.
async fn two_sessions(label: &str, first: &[Turn], second: &[Turn]) -> Direct {
    let one = driven(&format!("{label}-1"), "fake-session-0001", first);
    let two = driven(&format!("{label}-2"), "fake-session-0002", second);
    let d = Direct::start(Opts {
        scenario: leak(&one),
        timeout_s: 90,
        engine_env: vec![
            ("FAKE_ACP_KEEP_CURSOR", "1".into()),
            ("FAKE_ACP_EXIT_AFTER_PROMPT", first.len().to_string()),
            ("FAKE_ACP_RESTART_SCENARIO", two.display().to_string()),
        ],
        edit_cfg: Some(Box::new(|c| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = std::time::Duration::from_millis(10);
            c.direct.input_margin = std::time::Duration::ZERO;
            c.direct.input_min_window = std::time::Duration::from_secs(1);
        })),
        ..Opts::default()
    })
    .await;
    drive(&d, "opencode").await;
    assert_eq!(d.summary().fresh_sessions.len(), 1, "{}", d.engine_trace());
    d
}

fn goes_on(d: &Direct, what: &str) {
    let brakes = events(d, "brake");
    assert!(
        brakes.is_empty(),
        "TRIGGER PRESENT: {what}: an engine that knew nothing was ended for reading again: {brakes:?}"
    );
    // The claim of the last turn ended the run.
    assert_eq!(events(d, "done").len(), 1, "{what}: {:#?}", d.log.lines());
}

// ---- a new session and a compaction --------------------------------------------------------------------------------------------------

/// Twelve files read, then a new session that reads them again, one in each round.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_new_session_may_read_the_same_files_again() {
    let first: Vec<Turn> = (0..12).map(read).collect();
    let mut second = first.clone();
    second.push(claim());
    let d = two_sessions("i1439-again", &first, &second).await;
    goes_on(&d, "a new session");
}

/// Three rounds with nothing new, then a new session with nothing new: its second round is the fifth in a row.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_the_count_of_rounds_with_nothing_new_goes_on_in_a_new_session() {
    let first: Vec<Turn> = (0..3).map(echo).collect();
    let second: Vec<Turn> = (3..12).map(echo).collect();
    let d = two_sessions("i1439-count", &first, &second).await;
    let (_, last, detail) = stop_of(&d, "i1439-count");
    assert_eq!(
        last, 2,
        "TRIGGER PRESENT: the count started again in the new session: {detail}"
    );
    assert!(
        detail.contains("Rounds 1 to 2 of this session and the 3 before it were compared: "),
        "{detail}"
    );
    assert!(detail.ends_with(NOTHING), "{detail}");
}

/// A turn that says the conversation was shortened: Cline in the answer of a prompt, OpenCode in an update, and Cline's rounds without a prompt only
/// by the input of the next model call, which the session's token counts show.
fn shortened(how: &str, mut t: Turn) -> Turn {
    let figure = |total: u64| {
        json!({"sessionUpdate": "session_info_update", "_meta": {"harness": {"sessionUsage":
            {"inputTokens": 100, "outputTokens": 10, "cachedReadTokens": total, "cachedWriteTokens": 0}}}})
    };
    match how {
        "answer" => {
            t.meta = Some(json!({"harness": {"compactions": [{"mode": "auto", "tokensBefore": 83_795, "tokensAfter": 40_236}]}}));
        }
        "update" => t.updates.push(
            json!({"sessionUpdate": "session_info_update", "_meta": {"opencode/compaction": {"status": "completed", "messageId": "m", "reason": "auto"}}}),
        ),
        // Calls with 80,000, 84,000 and then 41,000 tokens of input.
        _ => t.updates.extend([80_000, 164_000, 205_000].map(figure)),
    }
    t
}

/// Seven files read, a compaction, and the same seven files again, one in each round.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_after_a_compaction_the_same_files_may_be_read_again() {
    let mut ended = Vec::new();
    for how in ["answer", "update", "tokens"] {
        let mut turns: Vec<Turn> = (0..7).map(read).collect();
        turns[6] = shortened(how, read(6));
        turns.extend((0..7).map(read));
        turns.push(claim());
        let dir = driven(&format!("i1439-{how}"), "fake-session-0001", &turns);
        let d = run(leak(&dir), "opencode").await;
        if events(&d, "brake").is_empty() {
            goes_on(&d, how);
        } else {
            ended.push(how);
        }
    }
    assert!(
        ended.is_empty(),
        "TRIGGER PRESENT: an engine that knew nothing was ended for reading again: {ended:?}"
    );
}

/// Pins the bound, green on the base too (it ended there sooner): a circle that is shortened in every round ends.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_circle_with_a_compaction_in_every_round_still_ends() {
    let turns: Vec<Turn> = (0..16).map(|_| shortened("answer", read(0))).collect();
    let dir = driven("i1439-short-circle", "fake-session-0001", &turns);
    let d = run(leak(&dir), "opencode").await;
    let (_, last, _) = stop_of(&d, "i1439-short-circle");
    assert!(last <= 11, "ended at round {last}");
}

// ---- a repository that ignores the records -----------------------------------------------------------------------------------------------

fn put(repo: &Path, rel: &str, text: &str) {
    let p = repo.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A repository whose first commit holds `a.txt`, and the folder of agentd's data beside it.
fn repo(label: &str) -> (PathBuf, PathBuf) {
    let d = scratch(label);
    let (repo, data) = (d.join("repo"), d.join("data"));
    std::fs::create_dir_all(&data).unwrap();
    put(&repo, "a.txt", "one\n");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    (repo, data)
}

/// Every way to ignore the records, the paths agentd moves aside, and a folder of the records that is a link: the tree has a fingerprint, the
/// records do not change it and the work does.
#[tokio::test]
async fn i1439_a_repository_that_ignores_the_records_has_a_fingerprint() {
    let rules = [
        ("root", ".gitignore", ".ham/\n"),
        ("star", ".gitignore", ".ham/*\n"),
        ("folder", ".gitignore", ".ham/lifecycle/\n"),
        ("inside", ".ham/.gitignore", "*\n"),
        ("info", ".git/info/exclude", ".ham\n"),
        ("docs", ".gitignore", "docs/\n"),
        ("hidden", ".gitignore", ".cline/\n"),
        ("dots", ".gitignore", ".*\n"),
        ("link", "elsewhere/x", "a folder outside the records\n"),
    ];
    let mut none = Vec::new();
    for (label, file, rule) in rules {
        let (repo, data) = repo(&format!("i1439-ignore-{label}"));
        put(&repo, file, rule);
        if label == "link" {
            std::os::unix::fs::symlink("elsewhere", repo.join(".ham")).unwrap();
        } else {
            put(&repo, ".ham/lifecycle/LOG.md", "one\n");
        }
        put(&repo, ".cline/hooks/pre.sh", "one\n");
        let hidden = [".cline/hooks/**".to_string()];
        let t = TreeFp::open(&data, &repo, &hidden).await.unwrap();
        let Some(first) = t.fingerprint().await else {
            none.push(label);
            continue;
        };
        if label != "link" {
            put(&repo, ".ham/lifecycle/LOG.md", "one\ntwo\n");
        }
        put(&repo, "docs/lifecycle/LOG.md", "one\n");
        put(&repo, ".cline/hooks/pre.sh", "two\n");
        let same = t.fingerprint().await;
        if same.is_none() {
            none.push(label);
            continue;
        }
        assert_eq!(same, Some(first.clone()), "{label}");
        // A name that only ends like the records' folder is work.
        put(&repo, "src/lifecycle/new.txt", "new\n");
        let second = t.fingerprint().await.unwrap();
        assert_ne!(first, second, "{label}: a new file");
        put(&repo, "a.txt", "two\n");
        assert_ne!(t.fingerprint().await, Some(second), "{label}: an edit");
    }
    assert!(
        none.is_empty(),
        "TRIGGER PRESENT: the tree could not be compared, which counts as a change: {none:?}"
    );
}

/// The rounds that make a repository ignore its records: the log is there, then the rule is written.
fn ignoring(rest: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut rounds = vec![
        writes(".ham/lifecycle/LOG.md", "started\n", vec![]),
        writes(".gitignore", ".ham/\n", vec![]),
    ];
    rounds.extend(rest);
    rounds
}

/// A whole run in such a repository: the same call again and again.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_circle_ends_in_a_repository_that_ignores_the_records() {
    let rounds = ignoring((0..12).map(|_| round(vec![shell("ls src", "calc.py")])));
    let (_, last, detail) = ends("i1439-ignored", rounds).await;
    // Round 4 is the first that lists the folder.
    about(last, 9);
    assert!(detail.ends_with(NOTHING), "{detail}");
}

/// The rule for rounds of text only rests on the same comparison.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_rounds_of_text_only_end_in_a_repository_that_ignores_the_records() {
    let rounds = ignoring((0..8).map(|_| json!({"text": "I will wait.", "iterations": 1})));
    let d = run(plugin_scenario("i1439-ignored-text", rounds), "cline").await;
    let rule = d.summary().goal_stop.clone().map(|g| g.rule);
    assert_eq!(
        rule.as_deref(),
        Some("text-only-stall"),
        "TRIGGER PRESENT: rounds of text only did not end: {}",
        events(&d, "round").len()
    );
}

// ---- the reader alone ----------------------------------------------------------------------------------------------------------------

/// A smaller model call is a shortened conversation only when it is the engine's own: a helper's calls are in the same counts while it runs. A
/// compaction the counts showed is not taken again from the answer of its prompt.
#[test]
fn i1439_a_helpers_small_call_is_no_shortened_conversation() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let read_again = |r: &mut Reader| {
        r.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "read", "kind": "read", "status": "completed",
                "rawInput": {"path": "src/part.py"}, "rawOutput": listing(1)}),
            tools,
        );
        r.take().answers
    };
    let total = |r: &mut Reader, n: u64| {
        r.update(
            &json!({"sessionUpdate": "session_info_update", "_meta": {"harness": {"sessionUsage": {"inputTokens": n}}}}),
            tools,
        );
    };
    let helper = |r: &mut Reader, update: &str, status: &str| {
        r.update(
            &json!({"sessionUpdate": update, "toolCallId": "h", "title": "spawn_agent: review", "kind": "other", "status": status}),
            tools,
        );
    };
    let mut r = Reader::default();
    assert!(read_again(&mut r));
    total(&mut r, 80_000);
    total(&mut r, 160_000);
    helper(&mut r, "tool_call", "pending");
    total(&mut r, 170_000);
    helper(&mut r, "tool_call_update", "completed");
    total(&mut r, 252_000);
    assert!(!read_again(&mut r), "a helper's call shortened nothing");
    total(&mut r, 292_000);
    assert!(read_again(&mut r), "a call of half the size");
    r.compaction_reported();
    assert!(!read_again(&mut r), "the same compaction, reported later");
    r.compaction_reported();
    assert!(read_again(&mut r), "another one");
    // The counts show a compaction in a round without a prompt; a later prompt reports another one, which they could not show.
    total(&mut r, 310_000);
    assert!(read_again(&mut r));
    r.prompt_began();
    r.compaction_reported();
    assert!(read_again(&mut r), "TRIGGER PRESENT: the later compaction");
}
