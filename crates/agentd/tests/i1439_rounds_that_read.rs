//! Issue 1439, the no-progress rule: five completed rounds in a row without a changed file ended a run whose goal was open, for example a long
//! analysis that only reads. A round without a changed file now counts toward that stop only when it also brought nothing new:
//!
//! * new is a tool answer the run had not seen, a check of the goal card with a new result, and a new line in the lifecycle records;
//! * as many rounds without a changed file as the rule allows, with something new among them, end nothing: the loop goes on, a `go-on` note says
//!   why, and the goal the next prompt quotes holds the checks of the goal card;
//! * a run in a circle still ends: the same calls with the same results (also when only a duration, a cycle number or the wording of the command
//!   differs) for that many rounds are the `no-progress` stop, whose words name the rounds compared and what was equal.
//!
//! Every test is a whole run: the real goal module in the real driver against the fake ACP engine. The scenarios are written by the tests into
//! a scratch folder (the fake engine takes an absolute path as a scenario's folder). The question of a run with an answer window is asked for
//! the same rule in `i461_goal_question.rs` (`goal_question_no_progress`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::news::Reader;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::goal::watch::WireTools;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::engine::goal::goal_engine;
use agentd::engine::tools::TitleStyle;
use common::plugin_folder;
use direct_support::{Direct, Opts};
use harness_protocol::direct::DirectOutcome;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const CARD: &str = "# Goal card\n\nSPECIFIC: explain how the parser reads a file.\nMEASURABLE: the goal is met when every check passes.\n1. `python -m pytest -q` -> exit 0\n2. `python -m pyflakes src` -> exit 0\nVERIFY: run every check last.\n";
pub const CHECK_ONE: &str = "1. `python -m pytest -q` -> exit 0";
pub const CHECK: &str = "python -m pytest -q";
pub const NONCE: &str = "TESTNONCE0000000";

fn settings() -> GoalSettings {
    let m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "20".to_string()),
        ("AGENTD_GOAL_SETTLE_MS", "600".to_string()),
        ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".to_string()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// A call of the shell tool as the pinned engine puts it on the wire: the command in `rawInput`, what it printed in `rawOutput`.
pub fn shell(command: &str, printed: &str) -> Value {
    json!({
        "title": format!("run_commands: {command}"),
        "kind": "execute",
        "input": {"commands": [command]},
        "output": [{"query": command, "result": printed, "success": true}],
    })
}

pub fn round(tools: Vec<Value>) -> Value {
    json!({"text": "I looked at the parser.", "tools": tools, "iterations": 3})
}

/// A round that writes `text` to `path` and makes the calls `tools`.
pub fn writes(path: &str, text: &str, tools: Vec<Value>) -> Value {
    let mut r = round(tools);
    r["edit"] = json!({"path": path, "text": text});
    r
}

/// The round that calls the completion tool.
pub fn done() -> Value {
    json!({"text": "Every check passes.", "complete": "the parser is explained", "iterations": 2})
}

pub fn leak(path: &std::path::Path) -> &'static str {
    Box::leak(path.display().to_string().into_boxed_str())
}

/// The folder of a scenario of the goal plugin with these follow-up rounds; the first prompt is served by `gave_up_no_change` (one bare read).
pub fn plugin_scenario(label: &str, rounds: Vec<Value>) -> &'static str {
    let dir = common::scratch(label);
    let script = json!({"transcripts": "gave_up_no_change", "gap_ms": 200, "rounds": rounds});
    std::fs::write(dir.join("goal.json"), script.to_string()).unwrap();
    leak(&dir)
}

pub async fn run(scenario: &'static str, engine: &str) -> Direct {
    let d = Direct::start(Opts {
        scenario,
        timeout_s: 90,
        ..Opts::default()
    })
    .await;
    drive(&d, engine).await;
    d
}

/// The run of `d` with the real goal module of `engine`.
pub async fn drive(d: &Direct, engine: &str) {
    let goal = GoalHook::new(settings(), goal_engine(engine).unwrap());
    goal.use_nonce(NONCE);
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
}

pub fn events(d: &Direct, phase: &str) -> Vec<Value> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == phase)
        .collect()
}

/// The run went past the rounds of the rule and ended on the engine's claim; the text of its first `go-on` note is returned.
pub fn went_on(d: &Direct) -> String {
    let brakes = events(d, "brake");
    assert!(
        brakes.is_empty(),
        "TRIGGER PRESENT: rounds that brought something new were ended for changing no file: {brakes:?}"
    );
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    let notes = events(d, "go-on");
    assert!(!notes.is_empty(), "no note says why the loop went on");
    let text = notes[0]["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("Goal loop goes on: rounds "), "{text}");
    assert!(text.contains(" changed no file but had "), "{text}");
    // a line of the client holds 160 characters
    assert!(text.chars().count() <= 160, "{text}");
    text
}

/// Twelve lines no other file of the scenario has.
pub fn listing(file: usize) -> String {
    (0..12)
        .map(|n| format!("def reader_{file}_{n}(source): return source.part_{n}\n"))
        .collect()
}

// ---- rounds that bring something new ------------------------------------------------------------------------------------------------

/// Seven rounds that each read a file the run had not read: the loop goes on, and the goal of the engine's next prompts holds the checks.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_rounds_that_read_new_files_go_on_with_the_checks_of_the_card() {
    let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", CARD, vec![])];
    rounds.extend((0..7).map(|n| round(vec![shell(&format!("cat src/part_{n}.py"), &listing(n))])));
    rounds.push(done());
    let d = run(plugin_scenario("i1439-read", rounds), "cline").await;
    let text = went_on(&d);
    assert!(text.contains("new tool answers"), "{text}");
    let log = d.fake_engine_log();
    assert!(
        log.lines()
            .any(|l| l.contains("verification queued for the goal") && l.contains(CHECK_ONE)),
        "the goal the plugin quotes holds the checks of the card: {}",
        d.engine_trace()
    );
}

/// The one new thing is the result of a check of the card, in two rounds: the command is the same each time, and only its counts differ.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_check_of_the_card_with_a_new_result_is_progress() {
    let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", CARD, vec![])];
    for result in [
        "3 failed, 9 passed in 0.41s",
        "2 failed, 10 passed in 0.44s",
    ] {
        rounds.extend((0..4).map(|_| round(vec![shell(CHECK, result)])));
    }
    rounds.push(done());
    let d = run(plugin_scenario("i1439-check", rounds), "cline").await;
    let text = went_on(&d);
    assert!(text.contains("a new check result"), "{text}");
}

/// The one new thing is a line of the run log, in two rounds; the fingerprint of the tree leaves that folder out.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_new_line_in_the_records_is_progress() {
    let same = || vec![shell("ls src", "calc.py")];
    let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", CARD, vec![])];
    let mut log = String::new();
    for theory in [
        "the reader skips blank lines",
        "the reader joins split lines",
    ] {
        log.push_str(&format!("Theory: {theory}.\n"));
        rounds.push(writes(".ham/lifecycle/LOG.md", &log, same()));
        rounds.extend((0..3).map(|_| round(same())));
    }
    rounds.push(done());
    let d = run(plugin_scenario("i1439-record", rounds), "cline").await;
    let text = went_on(&d);
    assert!(text.contains("new record lines"), "{text}");
}

/// The loop agentd drives itself: eight turns that each read something new (the first one also writes the goal card), then the claim line. The
/// continue prompt after the note holds the checks of the card.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_the_loop_agentd_drives_goes_on_while_its_rounds_read() {
    let dir = common::scratch("i1439-oc-read");
    let from = common::repo_root()
        .join("fixtures/engines/fake-acp/transcripts/direct/oc_goal_idle_rounds/handshake.jsonl");
    std::fs::copy(from, dir.join("handshake.jsonl")).unwrap();
    let line =
        |from: &str, message: Value| json!({"direction": from, "message": message}).to_string();
    let update = |u: Value| {
        let params = json!({"sessionId": "fake-session-0001", "update": u});
        line(
            "agent",
            json!({"jsonrpc": "2.0", "method": "session/update", "params": params}),
        )
    };
    for turn in 1..=9 {
        let id = turn + 2;
        let call = format!("fake-call-{turn}");
        let command = format!("cat src/part_{turn}.py");
        let params = json!({"prompt": [{"text": "<prompt>", "type": "text"}], "sessionId": "fake-session-0001"});
        let ask = json!({"id": id, "jsonrpc": "2.0", "method": "session/prompt", "params": params});
        let mut lines = vec![line("client", ask)];
        let text = if turn == 9 {
            format!("Every check passes.\nGOAL COMPLETE {NONCE}: the parser is explained")
        } else {
            lines.push(update(json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": "shell", "name": "shell",
                "kind": "execute", "status": "pending", "rawInput": {}})));
            lines.push(update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "title": command,
                "kind": "execute", "status": "in_progress", "rawInput": {"command": command}}),
            ));
            lines.push(update(json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": listing(turn)}}]})));
            "I read one more file.".to_string()
        };
        if turn == 1 {
            lines.push(update(json!({"sessionUpdate": "tool_call", "toolCallId": "fake-edit-1", "title": "write", "name": "write",
                "kind": "edit", "status": "pending", "rawInput": {}})));
            lines.push(update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "fake-edit-1", "status": "completed",
                "content": [{"type": "diff", "path": ".ham/lifecycle/GOAL.md", "oldText": null, "newText": CARD}]})));
        }
        lines.push(update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})));
        lines.push(line(
            "agent",
            json!({"id": id, "jsonrpc": "2.0", "result": {"stopReason": "end_turn"}}),
        ));
        std::fs::write(
            dir.join(format!("turn-{turn}.jsonl")),
            lines.join("\n") + "\n",
        )
        .unwrap();
    }
    let d = run(leak(&dir), "opencode").await;
    let brakes = events(&d, "brake");
    assert!(
        brakes.is_empty(),
        "TRIGGER PRESENT: rounds that brought something new were ended for changing no file: {brakes:?}"
    );
    assert_eq!(events(&d, "done").len(), 1, "{}", d.engine_trace());
    let notes = events(&d, "go-on");
    assert_eq!(notes.len(), 1, "{notes:?}");
    let text = notes[0]["text"].as_str().unwrap();
    assert!(text.contains("new tool answers"), "{text}");
    assert!(
        text.ends_with("The goal now quotes the card's checks."),
        "{text}"
    );
    let prompts = d.prompts_received();
    let with_checks = prompts.iter().filter(|p| p.contains(CHECK_ONE)).count();
    assert!(
        with_checks > 0 && with_checks < prompts.len() - 1,
        "the prompts after the note hold the checks: {prompts:#?}"
    );
}

// ---- a circle ------------------------------------------------------------------------------------------------------------------------

/// The same check with the same result again and again ends the run: a duration that differs, a cycle number in the run log and other words
/// for the same command make nothing new. The stop names the rounds it compared and what was equal.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_circle_still_ends_and_the_stop_says_what_was_equal() {
    let result = |n: usize| {
        format!(
            "tests/test_calc.py .....\ntests/test_parser.py .......\ntests/test_words.py ...\n15 passed in 0.{}s\n",
            40 + n
        )
    };
    let again = |n: usize| round(vec![shell(CHECK, &result(n))]);
    let logged = |n: usize| {
        let log: String = (0..=n)
            .map(|c| {
                format!(
                    "Cycle {c}: RUN | {CHECK} | exit 0 | 15 passed in 0.{}s\n",
                    40 + c
                )
            })
            .collect();
        writes(
            ".ham/lifecycle/LOG.md",
            &log,
            vec![shell(CHECK, &result(n))],
        )
    };
    let reworded = |n: usize| {
        let command = format!("cd . && {CHECK} | tail -n {}", 20 + n);
        round(vec![shell(&command, &result(n))])
    };
    let scenarios: [(&str, Vec<Value>); 3] = [
        ("i1439-again", (0..14).map(again).collect()),
        ("i1439-logged", (0..14).map(logged).collect()),
        ("i1439-reworded", (0..14).map(reworded).collect()),
    ];
    for (label, rounds) in scenarios {
        ends_as_a_circle(label, rounds).await;
    }
}

/// The bounds of what counts as new. A check whose result is never the same twice is news a few times between two changed files and not for
/// ever, and a call that prints only its own words back says nothing new.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_check_that_never_repeats_and_a_call_that_echoes_itself_still_end() {
    let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", CARD, vec![])];
    rounds.extend(
        (0..16).map(|n| round(vec![shell(CHECK, &format!("15 passed, seed {}", 7000 + n))])),
    );
    // The check still changed in the rounds the stop names, so the stop does not say that no answer was new.
    let (_, _, detail) = crate::i1439_circles_end::ends("i1439-seed", rounds).await;
    assert!(
        detail.contains("; only short answers changed; "),
        "TRIGGER PRESENT: the stop says that nothing changed: {detail}"
    );
    let echo = |n: usize| {
        round(vec![shell(
            &format!("echo looking again {n}"),
            &format!("looking again {n}"),
        )])
    };
    ends_as_a_circle("i1439-echo", (0..14).map(echo).collect()).await;
}

/// A helper agent's final words are a model's words, as the text of a round is: a run that starts one helper after another, each with other
/// words back and no call of its own that reads something, is a circle.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_the_words_of_a_helper_agent_alone_are_nothing_new() {
    let helper = |n: usize| {
        let words: String = (0..5)
            .map(|k| format!("Finding {n}-{k}: the parser looks right.\n"))
            .collect();
        round(vec![
            json!({"title": "spawn_agent: review", "kind": "other",
            "input": {"task": format!("review the parser once more, pass {n}")}, "output": {"text": words}}),
        ])
    };
    let rounds = (0..14).map(helper).collect();
    let (_, _, detail) = crate::i1439_circles_end::ends("i1439-helper", rounds).await;
    assert!(
        detail.contains(" brought nothing new. ")
            && detail.ends_with(", and the harness saw no new tool answer but the words of helper agents, no new check result and no new line in the records."),
        "{detail}"
    );
}

/// A circle that keeps its records: each round runs the same check, adds three rows with the next cycle number and the head to the run log,
/// reads them back with their line numbers and commits the log. The numbers, the hashes and the words of its own message are nothing new.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_circle_that_commits_its_log_every_round_still_ends() {
    let head = |n: usize| format!("{:07x}", 0x3f2_a9c1 + n * 0x1_3577);
    let rows = |n: usize| {
        [CHECK, "python -m pyflakes src", "git status"]
            .map(|c| format!("Cycle {n}: RUN | {c} | exit 0 (at {})\n", head(n)))
    };
    let rounds = (0..14)
        .map(|n| {
            let log: String = (0..=n).flat_map(rows).collect();
            let read: String = (0..3)
                .zip(rows(n))
                .map(|(k, row)| format!("{} | {row}", 3 * n + k + 1))
                .collect();
            let commit = format!("git commit -m \"Record cycle {n}\"");
            let said = format!(
                "[main {}] Record cycle {n}\n 1 file changed, 1 insertion(+)\n",
                head(n + 1)
            );
            let calls = vec![
                shell(CHECK, "15 passed in 0.41s"),
                shell("tail -n 3 .ham/lifecycle/LOG.md", &read),
                shell(&commit, &said),
            ];
            writes(".ham/lifecycle/LOG.md", &log, calls)
        })
        .collect();
    ends_as_a_circle("i1439-commits", rounds).await;
}

/// In the loop agentd drives a tree the work was in before is no change. The stop of such edits says so, not that the files were the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_the_stop_of_edits_that_undo_each_other_says_what_was_equal() {
    let d = run("oc_goal_cycle", "opencode").await;
    let detail = d.summary().detail.clone().unwrap_or_default();
    assert!(
        detail.contains(" were compared: the files were as an earlier round left them, and "),
        "the stop does not say that an earlier tree came back: {detail}"
    );
}

/// The reader alone, one answer after the other: a commit id is no difference, a long number and a word of the same letters are, a check has its
/// results anew after a changed file, and three lines that differ for another reason are new each time (the known limit).
#[test]
fn i1439_what_the_reader_takes_for_new() {
    let mut r = Reader::default();
    r.set_checks(vec![CHECK.to_string()]);
    let answer = |r: &mut Reader, command: &str, printed: &str| {
        let update = json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "run_commands", "kind": "execute", "status": "completed",
            "rawInput": {"commands": [command]}, "rawOutput": [{"query": command, "result": printed, "success": true}]});
        let tools = WireTools {
            completion: "mark_goal_complete",
            delegate: Some("spawn_agent"),
            title: TitleStyle::NameColonArgs,
        };
        r.update(&update, tools);
        r.take()
    };
    assert!(answer(&mut r, CHECK, "at 3f2a9c1").checks);
    assert!(!answer(&mut r, CHECK, "at 40df138").any(), "a commit id");
    assert!(answer(&mut r, CHECK, "at 1000001").checks, "a long number");
    assert!(answer(&mut r, CHECK, "at 1000002").checks, "another number");
    assert!(answer(&mut r, CHECK, "at defaced").checks, "a word");
    assert!(
        !answer(&mut r, CHECK, "at 1000001").any(),
        "a result it had"
    );
    r.file_changed();
    assert!(answer(&mut r, CHECK, "at 1000001").checks, "a changed file");
    for n in 0..9 {
        let noise = format!("a{n}x\nb{n}x\nc{n}x");
        assert!(answer(&mut r, "./noise", &noise).answers, "{n}");
    }
}

/// A run of the scenario `rounds` ends on `no-progress` with the words of a circle.
async fn ends_as_a_circle(label: &str, rounds: Vec<Value>) {
    let d = run(plugin_scenario(label, rounds), "cline").await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{label}: {}",
        d.engine_trace()
    );
    let stop = s.goal_stop.clone().expect("a stop of the goal loop");
    assert_eq!(stop.rule, "no-progress", "{label}");
    let detail = s.detail.clone().unwrap_or_default();
    assert!(
        detail.contains(
            " rounds in a row changed no file and brought nothing new. Rule: no-progress. Rounds "
        ),
        "{label}: the stop does not say that nothing was new: {detail}"
    );
    assert!(
            detail.ends_with(" were compared: the files were the same, and the harness saw no new tool answer, no new check result and no new line in the records."),
            "{label}: {detail}"
        );
    assert!(
        s.label
            .ends_with(" rounds in a row changed no file and brought nothing new)"),
        "{label}: {}",
        s.label
    );
}
