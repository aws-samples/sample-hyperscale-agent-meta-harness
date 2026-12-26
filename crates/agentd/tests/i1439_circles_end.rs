//! Issue 1439, second part: a stuck run ends and a working one goes on, and the stop says why.
//!
//! * a call that prints its own words brings nothing new, however many lines it prints and however the words change;
//! * a changed short answer, a short failure and a new call with a known answer count in five rounds between two changed files, and so do
//!   new lines of the records when they are all a round brought. After that the stop says what still changed.
//!
//! Every test is a whole run, with the helpers of `i1439_rounds_that_read.rs`. The rounds a stop names are those the module counts: round 1 is the
//! first prompt, which reads one file and gets no answer on the wire.
#![allow(clippy::unwrap_used)]

use crate::direct_support::Direct;
use crate::i1439_rounds_that_read::{
    CARD, CHECK, done, events, listing, plugin_scenario, round, run, shell, went_on, writes,
};
use agentd::direct::goal::machine::{Decision, Fp, Limits, Machine, News, Obs};
use agentd::direct::goal::news::Reader;
use agentd::direct::goal::rounds::RoundEnd;
use agentd::direct::goal::watch::WireTools;
use agentd::engine::tools::TitleStyle;
use harness_protocol::direct::DirectOutcome;
use serde_json::{Value, json};
use std::time::Instant;

const LOG: &str = ".ham/lifecycle/LOG.md";
/// The end of a stop whose rounds brought nothing at all.
pub const NOTHING: &str =
    "and the harness saw no new tool answer, no new check result and no new line in the records.";

/// What round `n` of a circle is or calls.
type Call<'a> = dyn Fn(usize) -> Value + 'a;
type Calls<'a> = dyn Fn(usize) -> Vec<Value> + 'a;

/// A word no other `(n, k)` gives, with no digit in it.
pub fn word(n: usize, k: usize) -> String {
    let letter = |i: usize| char::from(b'a' + u8::try_from(i % 26).unwrap());
    format!("w{}{}{}q", letter(n), letter(k), letter(n * 7 + k))
}

/// A status of `lines` lines whose words are others in each round `n`.
fn status(n: usize, lines: usize) -> String {
    (0..lines)
        .map(|k| format!("{} and {} are still open\n", word(n, k), word(n, k + 13)))
        .collect()
}

/// `text` as a file viewer prints it from line `from` on.
fn numbered(text: &str, from: usize) -> String {
    text.lines()
        .enumerate()
        .map(|(k, l)| format!("{} | {l}\n", from + k))
        .collect()
}

/// `shell` for a call that failed.
fn fails(command: &str, printed: &str) -> Value {
    let mut call = shell(command, printed);
    call["output"][0]["success"] = json!(false);
    call
}

/// The run ends on `no-progress`; the first and the last round its stop compared, and the words of the stop.
pub async fn ends(label: &str, rounds: Vec<Value>) -> (u64, u64, String) {
    stop_of(&run(plugin_scenario(label, rounds), "cline").await, label)
}

/// Whether the run ended on `no-progress`; a scenario that runs out of rounds ends on another rule or not at all.
fn is_circle(d: &Direct) -> bool {
    d.summary()
        .goal_stop
        .is_some_and(|g| g.rule == "no-progress")
}

pub fn stop_of(d: &Direct, label: &str) -> (u64, u64, String) {
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "TRIGGER PRESENT: {label}: the circle did not end: {:?}",
        events(d, "go-on")
    );
    assert_eq!(
        s.goal_stop.as_ref().map(|g| g.rule.as_str()),
        Some("no-progress"),
        "{label}"
    );
    let detail = s.detail.clone().unwrap_or_default();
    let named: Vec<u64> = detail
        .split(" Rounds ")
        .nth(1)
        .unwrap()
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|w| w.parse().ok())
        .collect();
    (named[0], named[1], detail)
}

/// The circle ended, and not before round `expected`. On a loaded machine one look can read several rounds, which then use the bound once, so a
/// whole run can end later; `i1439_each_circle_ends_after_its_number_of_rounds` pins the exact numbers.
pub fn about(last: u64, expected: u64) {
    assert!(
        last >= expected,
        "the circle ended at round {last}, before {expected}"
    );
}

// ---- its own words -------------------------------------------------------------------------------------------------------------------

/// The same check, then a status of three or of ten lines whose words change each time: by `cat <<EOF`, by a Python print with written line
/// breaks, around the known result of the check, and by notes written outside the repository and read back with line numbers.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_status_in_its_own_words_does_not_keep_a_run_alive() {
    let here = |lines: usize| {
        move |n: usize| {
            let text = status(n, lines);
            vec![shell(&format!("cat <<EOF\n{text}EOF"), &text)]
        }
    };
    let python = |n: usize| {
        let text = status(n, 3);
        let code = text.trim_end().replace('\n', "\\n");
        vec![shell(&format!("python3 -c \"print('{code}')\""), &text)]
    };
    let around = |n: usize| {
        let asked: String = (0..3)
            .map(|k| format!("echo {}: $(tail -n 1 /tmp/check.txt)\n", word(n, k)))
            .collect();
        let said: String = (0..3)
            .map(|k| format!("{}: 15 passed\n", word(n, k)))
            .collect();
        vec![shell(&asked, &said)]
    };
    let notes = |n: usize| {
        let text = status(n, 3);
        vec![
            json!({"title": "editor: notes", "kind": "edit", "input": {"path": "/tmp/notes.md", "new_text": text}, "output": "ok"}),
            shell(
                &format!("tail -n 3 /tmp/notes.md | nl # {n}"),
                &numbered(&text, 3 * n + 1),
            ),
        ]
    };
    let kinds: [(&str, Box<Calls>); 5] = [
        ("i1439-own-three", Box::new(here(3))),
        ("i1439-own-ten", Box::new(here(10))),
        ("i1439-own-python", Box::new(python)),
        ("i1439-own-around", Box::new(around)),
        ("i1439-own-notes", Box::new(notes)),
    ];
    let mut kept = Vec::new();
    for (label, calls) in kinds {
        let rounds = (0..16)
            .map(|n| round([vec![shell(CHECK, "15 passed in 0.41s")], calls(n)].concat()))
            .collect();
        let d = run(plugin_scenario(label, rounds), "cline").await;
        if !is_circle(&d) {
            kept.push(label);
            continue;
        }
        let (_, last, detail) = stop_of(&d, label);
        // Round 2 runs the check for the first time. A call that prints the known result among its own words, or notes the engine wrote
        // before, is a new call with a known answer.
        if matches!(label, "i1439-own-around" | "i1439-own-notes") {
            about(last, 12);
            assert!(
                detail.contains("only answers seen before came back;"),
                "{label}: {detail}"
            );
        } else {
            about(last, 7);
            assert!(detail.ends_with(NOTHING), "{label}: {detail}");
        }
    }
    assert!(
        kept.is_empty(),
        "TRIGGER PRESENT: these rounds of their own words kept the run alive: {kept:?}"
    );
}

// ---- short answers -------------------------------------------------------------------------------------------------------------------

type Kind = (&'static str, fn(usize) -> Value);

/// The four kinds of rounds whose news is one or two lines.
fn short_kinds() -> [Kind; 4] {
    [
        ("poll", |n| {
            shell(
                "sleep 60; tail -n 1 build.log",
                &format!("{} of 900 done", 390 + 22 * n),
            )
        }),
        ("diagnosis", |n| {
            fails(
                &format!("python tools/probe_{n}.py"),
                &format!("ImportError: no module named {}", word(n, 1)),
            )
        }),
        ("negative", |n| {
            shell(&format!("grep -c {} src/calc.py", 400 + n), "0")
        }),
        ("known", |n| {
            shell(
                &format!("git log --oneline -- src/{}.py", word(n, 4)),
                "first commit\nsecond commit\nthird commit\nfourth commit",
            )
        }),
    ]
}

/// Seven such rounds and then the claim: the run goes on.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_polling_a_diagnosis_and_negative_checks_go_on() {
    let mut ended = Vec::new();
    for (kind, call) in short_kinds() {
        // The card is the one file the run leaves, so the claim at its end is reported as done.
        let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", CARD, vec![])];
        rounds.extend((0..7).map(|n| round(vec![call(n)])));
        rounds.push(done());
        let d = run(
            plugin_scenario(&format!("i1439-on-{kind}"), rounds),
            "cline",
        )
        .await;
        if events(&d, "brake").is_empty() {
            went_on(&d);
        } else {
            ended.push((kind, d.summary().detail.clone()));
        }
    }
    assert!(
        ended.is_empty(),
        "TRIGGER PRESENT: rounds whose news was short were ended: {ended:?}"
    );
}

/// The same kinds without end: five rounds count, five more end the run, and the stop does not say that nothing was seen.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_short_answers_count_in_five_rounds_and_the_stop_says_what_changed() {
    for (kind, call) in short_kinds() {
        let rounds = (0..18).map(|n| round(vec![call(n)])).collect();
        let (first, last, detail) = ends(&format!("i1439-end-{kind}"), rounds).await;
        assert!(
            !detail.contains("brought nothing new") && !detail.contains("saw no new tool answer"),
            "TRIGGER PRESENT: {kind}: the stop of rounds {first} to {last} says that no answer was new: {detail}"
        );
        let said = match kind {
            "poll" | "diagnosis" => "only short answers changed;",
            _ => "only answers seen before came back;",
        };
        assert!(detail.contains(said), "{kind}: {detail}");
        // The first answer of a call that succeeded is new and none of the five.
        let counted = if kind == "diagnosis" { 6 } else { 7 };
        about(last, counted + 5);
    }
}

/// Pins what stays, green on the base too: a changed file gives the five rounds back.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_changed_file_gives_the_rounds_of_short_answers_back() {
    let poll = short_kinds()[0].1;
    let mut rounds: Vec<Value> = Vec::new();
    for part in 0..3 {
        rounds.push(writes("src/part.py", &format!("PART = {part}\n"), vec![]));
        rounds.extend((0..4).map(|n| round(vec![poll(10 * part + n)])));
    }
    rounds.push(done());
    let d = run(plugin_scenario("i1439-back", rounds), "cline").await;
    assert!(events(&d, "brake").is_empty(), "{:?}", events(&d, "brake"));
}

/// Feeds one call in each round to the reader and the machine: the round that ends the run and the words of the stop.
fn ends_with(call: &dyn Fn(usize) -> Value, sentence: bool) -> Option<(usize, String)> {
    let at = Instant::now();
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let (mut reader, mut machine) = (Reader::default(), Machine::new(Limits::default()));
    (1..=40).find_map(|n| {
            let c = call(n);
            let update = json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": c["title"], "kind": c["kind"],
                "status": "completed", "rawInput": c["input"], "rawOutput": c["output"]});
            reader.update(&update, tools);
            if sentence {
                reader.records_read(&[n as u64]);
            }
            let end = RoundEnd {
                n: n as u64,
                status: "completed".to_string(),
                iterations: 3,
                text: "I looked.".to_string(),
                error: None,
            };
            machine.observe(at, Obs::News(reader.take()));
            machine.observe(at, Obs::End { end, fp: Fp::Same });
            match machine.decide(at) {
            Decision::Brake(b) => Some((n, b.detail)),
            _ => None,
        }
        })
}

/// The reader and the machine alone, one round after the other: the round each circle ends at.
#[test]
fn i1439_each_circle_ends_after_its_number_of_rounds() {
    let ends_at =
        |call: &dyn Fn(usize) -> Value, sentence: bool| ends_with(call, sentence).map(|e| e.0);
    let own = |n: usize| {
        let text = status(n, 10);
        shell(&format!("cat <<EOF\n{text}EOF"), &text)
    };
    let same = |_: usize| shell("ls src", "calc.py");
    // A poll that waits another time in each round is the same call.
    let waits = |n: usize| {
        let said = format!("{} of 900 done", 390 + 22 * n);
        shell(&format!("sleep {}; tail -n 1 build.log", 60 + n), &said)
    };
    let mut found = vec![
        ("own words", ends_at(&own, false)),
        ("the same call", ends_at(&same, false)),
        ("records", ends_at(&same, true)),
        ("another wait", ends_at(&waits, false)),
    ];
    found.extend(short_kinds().map(|(kind, call)| (kind, ends_at(&call, false))));
    let expected = [
        ("own words", Some(5)),
        // The first round of these brings an answer nobody saw before.
        ("the same call", Some(6)),
        ("records", Some(11)),
        ("another wait", Some(11)),
        ("poll", Some(11)),
        ("diagnosis", Some(10)),
        ("negative", Some(11)),
        ("known", Some(11)),
    ];
    assert_eq!(
        found, expected,
        "TRIGGER PRESENT: a circle ends at another round"
    );
}

/// Circles that an ordinary command makes, by the reader and the machine alone: the round each ends at and what its stop says.
#[test]
fn i1439_ordinary_circles_end_and_the_stop_says_what_changed() {
    let edit = |path: &str, text: &str| json!({"title": "editor", "kind": "edit", "input": {"path": path, "new_text": text}, "output": "ok"});
    let left = |n: usize| format!("{} files left", 90 - n);
    // A program the engine wrote prints a count before words of its own text.
    let counter = |n: usize| match n {
        1 => edit("count.py", "print(left(), \"files left\")\n"),
        _ => shell("python3 count.py", &left(n)),
    };
    let described = |n: usize| {
        let input = json!({"command": "sleep 60; tail -n 1 build.log", "description": format!("Look, try {}", word(n, 1))});
        json!({"title": "shell", "kind": "execute", "input": input, "output": left(n)})
    };
    let waits = |n: usize| {
        shell(
            &format!("sleep {}s;tail -n{} a.log", 60 + n, 1 + n),
            &left(n),
        )
    };
    let commits = |n: usize| {
        let said = format!(
            "[main {:07x}] Record {}\n 1 file changed, {n} insertions(+), 3 deletions(-)\n",
            0x3f2_a9c1 + n,
            word(n, 1)
        );
        shell(&format!("git commit -am \"Record {}\"", word(n, 1)), &said)
    };
    let probes = |n: usize| {
        shell(
            &format!("grep -q {} a.py && echo found || echo missing", word(n, 1)),
            "missing",
        )
    };
    // Notes the engine wrote and then reads, one part in each round; no file of the work changed.
    let own_files = |n: usize| match n {
        1 => edit("all.py", &(2..20).map(listing).collect::<String>()),
        _ => shell(&format!("cat src/part_{n}.py"), &listing(n)),
    };
    let helpers = |n: usize| json!({"title": "spawn_agent: review", "kind": "other", "input": {"task": word(n, 1)}, "output": {"text": word(n, 2)}});
    let short = "only short answers changed;";
    let known = "only answers seen before came back;";
    let rows: [(&str, &Call, usize, &str); 7] = [
        ("counter", &counter, 12, short),
        ("described", &described, 11, short),
        ("waits", &waits, 11, short),
        ("commits", &commits, 5, NOTHING),
        ("probes", &probes, 10, known),
        ("own files", &own_files, 11, known),
        (
            "helpers",
            &helpers,
            5,
            "saw no new tool answer but the words of helper agents, no new check",
        ),
    ];
    let mut wrong = Vec::new();
    for (kind, call, round, words) in rows {
        match ends_with(call, false) {
            Some((n, detail)) if n == round && detail.contains(words) => {}
            other => wrong.push((kind, other)),
        }
    }
    assert!(
        wrong.is_empty(),
        "TRIGGER PRESENT: these circles end otherwise: {wrong:#?}"
    );
}

/// A call that prints one of two words of its own says something new when the word changes: as a check of the card, and as any repeated call.
#[test]
fn i1439_a_verdict_in_the_words_of_its_call_is_a_changed_result() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let command = "test -s out.txt && echo \"PASS\" || echo \"FAIL\"";
    for check in [true, false] {
        let mut r = Reader::default();
        if check {
            r.set_checks(vec![command.to_string()]);
        }
        let mut says = |word: &str| {
            r.update(
                &json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "run_commands", "kind": "execute", "status": "completed",
                    "rawInput": {"commands": [command]}, "rawOutput": word}),
                tools,
            );
            r.take()
        };
        says("FAIL");
        assert!(!says("FAIL").any(), "check {check}: the same result");
        let news = says("PASS");
        assert!(
            if check { news.checks } else { news.answers },
            "TRIGGER PRESENT: check {check}: a verdict that changed is not seen: {news:?}"
        );
        assert!(!says("FAIL").any(), "check {check}: a result it had");
    }
}

/// Real work, green on the base too: a file of the work the engine wrote is read back part by part, and each read is new.
#[test]
fn i1439_the_engines_own_files_read_back_are_new_once_the_work_changed() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let brings = |r: &mut Reader, c: Value| {
        r.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": c["title"], "kind": c["kind"],
                "status": "completed", "rawInput": c["input"], "rawOutput": c["output"]}),
            tools,
        );
        r.take()
    };
    let mut r = Reader::default();
    let text: String = (0..12).map(listing).collect();
    brings(
        &mut r,
        json!({"title": "editor", "kind": "edit", "input": {"path": "src/all.py", "new_text": text}, "output": "ok"}),
    );
    r.file_changed();
    let ended: Vec<usize> = (0..12)
        .filter(|n| {
            let read = shell(&format!("cat src/part_{n}.py"), &listing(*n));
            !brings(&mut r, read).answers
        })
        .collect();
    assert!(
        ended.is_empty(),
        "TRIGGER PRESENT: these reads of the engine's own files brought nothing new: {ended:?}"
    );
}

/// A path that was an argument before is an answer when a search finds it, given bare or in quotes; green on the base too.
#[test]
fn i1439_a_path_named_before_is_an_answer_of_a_search() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut taken = Vec::new();
    for (named, input) in [
        ("bare", json!({"path": "src/other.py"})),
        ("quoted", json!({"commands": ["cat \"src/other.py\""]})),
    ] {
        let mut r = Reader::default();
        let mut brings = |input: Value, output: &str| {
            r.update(
                &json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "tool", "kind": "read", "status": "completed",
                    "rawInput": input, "rawOutput": output}),
                tools,
            );
            r.take()
        };
        brings(input, "x = 1");
        if !brings(json!({"commands": ["rg -l parse"]}), "src/other.py").answers {
            taken.push(named);
        }
    }
    assert!(
        taken.is_empty(),
        "TRIGGER PRESENT: a path a search found is taken for the engine's own words: {taken:?}"
    );
}

/// The same as a whole run: a file is written, then read part by part for thirteen rounds, and the run goes on.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_run_that_reviews_the_file_it_wrote_goes_on() {
    let text: String = (0..13).map(listing).collect();
    let mut rounds = vec![writes("src/all.py", &text, vec![])];
    rounds.extend((0..13).map(|n| {
        let read = format!("sed -n '{},{}p' src/all.py", 12 * n + 1, 12 * n + 12);
        round(vec![shell(&read, &listing(n))])
    }));
    rounds.push(done());
    let d = run(plugin_scenario("i1439-review", rounds), "cline").await;
    went_on(&d);
}

/// The write of a changed file is heard after the tree that holds it was measured (here the engine saves the same text once more, which gives the
/// same order without a race): the reads of that file are new all the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_write_heard_after_its_change_was_counted_is_no_note() {
    let text: String = (0..13).map(listing).collect();
    let mut rounds: Vec<Value> = (0..2)
        .map(|_| writes("src/all.py", &text, vec![]))
        .collect();
    // The call is read before the end of its round, as with a real engine, which asks its model once more after a call.
    rounds.iter_mut().for_each(|r| r["hold_ms"] = json!(400));
    // The tree of the round before is measured before the first write, on a busy machine too.
    rounds[0]["delay_ms"] = json!(2000);
    rounds.extend((0..13).map(|n| {
        let read = format!("sed -n '{},{}p' src/all.py", 12 * n + 1, 12 * n + 12);
        round(vec![shell(&read, &listing(n))])
    }));
    rounds.push(done());
    let d = run(plugin_scenario("i1439-late-write", rounds), "cline").await;
    went_on(&d);
}

/// Only the first round after a changed file is excused: a circle of new notes outside the work, each read back, still ends.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_notes_after_a_changed_file_still_end_the_run() {
    let mut rounds = vec![writes("src/all.py", &listing(99), vec![])];
    rounds.extend((0..20).map(|n| {
        let note = shell(&format!("cat > /var/notes/n <<'E'\n{}E", listing(n)), "");
        let mut r = round(vec![note, shell("cat /var/notes/n", &listing(n))]);
        r["hold_ms"] = json!(60);
        r
    }));
    rounds.push(done());
    let d = run(plugin_scenario("i1439-notes", rounds), "cline").await;
    let brakes = events(&d, "brake");
    assert_eq!(
        brakes.len(),
        1,
        "the circle of notes went on: {}",
        d.engine_trace()
    );
    assert_eq!(brakes[0]["rule"], "no-progress");
    eprintln!("NOTES-END {}", brakes[0]["text"]);
}

/// Pins the edge of the carried count (the code before had none): a full row leaves the new session one round, and news in it breaks the row.
#[test]
fn i1439_a_full_row_leaves_a_new_session_one_round() {
    let at = Instant::now();
    let round = |m: &mut Machine, n: u64, news: News| {
        let end = RoundEnd {
            n,
            status: "completed".to_string(),
            iterations: 3,
            text: "I looked.".to_string(),
            error: None,
        };
        m.observe(at, Obs::Start { n });
        m.observe(at, Obs::News(news));
        m.observe(at, Obs::End { end, fp: Fp::Same });
        m.decide(at)
    };
    let mut old = Machine::new(Limits::default());
    for n in 1..=5 {
        round(&mut old, n, News::default());
    }
    assert!(matches!(old.decide(at), Decision::Brake(_)));
    let next = || Machine::new(Limits::default()).carrying(&old);
    assert_eq!(next().decide(at), Decision::Wait);
    match round(&mut next(), 1, News::default()) {
        Decision::Brake(b) => assert!(
            b.detail
                .contains(" Round 1 of this session and the 4 before it were compared: "),
            "{}",
            b.detail
        ),
        other => panic!("expected the brake, got {other:?}"),
    }
    let answers = News {
        answers: true,
        ..News::default()
    };
    let mut m = next();
    assert_eq!(round(&mut m, 1, answers), Decision::Wait);
    assert_eq!(round(&mut m, 2, News::default()), Decision::Wait);
}

// ---- the records -------------------------------------------------------------------------------------------------------------------------

/// One more free sentence in the run log, three of them read back in the same round, and one more sentence in the goal card.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_free_sentences_in_the_records_do_not_keep_a_run_alive() {
    let log = |n: usize, lines: usize| (0..=n).map(|c| status(c, lines)).collect::<String>();
    let same = || shell("ls src", "calc.py");
    let kinds: [(&str, Box<Call>); 3] = [
        (
            "i1439-log",
            Box::new(move |n| writes(LOG, &log(n, 1), vec![same()])),
        ),
        (
            "i1439-log-read",
            Box::new(move |n| {
                let from = 3 * n + 1;
                let read = shell(
                    &format!("sed -n '{from},$p' {LOG}"),
                    &numbered(&status(n, 3), from),
                );
                let mut r = writes(LOG, &log(n, 3), vec![read]);
                r["edit_first"] = json!(true);
                r
            }),
        ),
        (
            "i1439-card",
            Box::new(move |n| {
                let card = format!("{CARD}{}", log(n, 1));
                writes(".ham/lifecycle/GOAL.md", &card, vec![same()])
            }),
        ),
    ];
    let mut kept = Vec::new();
    for (label, one) in kinds {
        let rounds = (0..16).map(one).collect();
        let d = run(plugin_scenario(label, rounds), "cline").await;
        if !is_circle(&d) {
            kept.push(label);
            continue;
        }
        let (_, last, detail) = stop_of(&d, label);
        assert!(last >= 11, "{label} ended at round {last}: {detail}");
        assert!(
            detail.contains("only the records gained lines;"),
            "{label}: {detail}"
        );
    }
    assert!(
        kept.is_empty(),
        "TRIGGER PRESENT: sentences in the records kept the run alive: {kept:?}"
    );
}

/// Pins what stays, green on the base too: the pack's rows of checks that ran and gave another result. Nine rounds with two checks go on.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_run_rows_with_new_results_go_on() {
    let mut log = String::new();
    let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", CARD, vec![])];
    for n in 0..9 {
        let command = [CHECK, "python -m pyflakes src"][n % 2];
        let result = format!("{} failed, {} passed", 20 - n, 3 + n);
        log.push_str(&format!("RUN | {command} | exit 1 | {result}\n"));
        rounds.push(writes(LOG, &log, vec![fails(command, &result)]));
    }
    rounds.push(done());
    let d = run(plugin_scenario("i1439-rows", rounds), "cline").await;
    let text = went_on(&d);
    assert!(text.contains("a new check result"), "{text}");
}

// ---- the words -----------------------------------------------------------------------------------------------------------------------------

fn reading(from: usize, n: usize) -> impl Iterator<Item = Value> {
    (from..from + n).map(|k| round(vec![shell(&format!("cat src/part_{k}.py"), &listing(k))]))
}

/// A card with no numbered line is not called missing.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_card_without_numbered_checks_is_not_called_missing() {
    let card = "# Goal card\n\nSPECIFIC: explain how the parser reads a file.\n";
    let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", card, vec![])];
    rounds.extend(reading(0, 7));
    rounds.push(done());
    let d = run(plugin_scenario("i1439-bare-card", rounds), "cline").await;
    let text = went_on(&d);
    assert!(
        text.ends_with("The card has no numbered checks to quote."),
        "TRIGGER PRESENT: a card without numbered lines is called missing: {text}"
    );
}

/// Once a file changed, the goal still quotes the checks and does not say that no file changed. No goal says it: the plugin quotes the goal at
/// the end of the round that changed the file, before agentd has seen that round.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_the_goal_does_not_say_that_no_file_changed_after_one_did() {
    let since = "since rounds went by without a changed file";
    let check = "1. `python -m pytest -q` -> exit 0";
    let mut rounds = vec![writes(".ham/lifecycle/GOAL.md", CARD, vec![])];
    rounds.extend(reading(0, 7));
    rounds.push(writes("src/part.py", "PART = 1\n", vec![]));
    rounds.extend(reading(10, 2));
    rounds.push(done());
    let d = run(plugin_scenario("i1439-since", rounds), "cline").await;
    went_on(&d);
    let log = d.fake_engine_log();
    let goals: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("verification queued for the goal"))
        .collect();
    let last = goals.last().unwrap();
    assert!(last.contains(check), "{last}");
    assert!(
        !goals.iter().any(|g| g.contains(since)),
        "TRIGGER PRESENT: the goal says that no file changed after one did: {last}"
    );
}
