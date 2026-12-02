//! The goal the engine works toward is the run's own first prompt. The worker composes the goal text from that prompt, so no model
//! has to follow anything for the goal to exist: the person's prompt, an empty line, and the harness's short rule on the goal card and on
//! `BLOCKED:` (the tail, which is today's fixed goal text without its first sentence and with one clause reworded).
//!
//! These are the pure pieces: [`goal_from_prompt`] and the settings of a run ([`GoalSettings::with_prompt`], which `arm` calls). The whole
//! loop with the scripted engine is in `direct_goal.rs` (Cline's plugin loop) and `b791_goal_run.rs` (the loop the harness drives).
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::settings::{
    DEFAULT_GOAL_TEXT, GOAL_ESTIMATE_ASK, GOAL_FIRST_SENTENCE, GOAL_NAMES_PROMPT, GoalSettings,
    MAX_GOAL_TEXT, OUTSIDE_CHECKOUT_NOTE, goal_from_prompt, goal_text_in, strip_outside_note,
};
use agentd::direct::input::{DigestSources, StopWhy, digest, new_session_prompt};
use agentd::direct::messages::earlier::Earlier;
use agentd::direct::records::{DEFAULT_BASE, EARLIER_BASE};
use harness_protocol::direct::{CONTINUATION_MARK, DIGEST_BUDGET_BYTES, GoalOptions};
use std::collections::BTreeMap;
use std::path::Path;

/// The fixed goal text of the releases before, byte for byte: what the engine gets when the prompt is not the goal.
const FIXED: &str = "Finish the task you were given. If this task has a lifecycle goal card (.ham/lifecycle/GOAL.md, or the same path with the folder that .ham/records names in place of .ham), its numbered checks are the goal: every check must pass in a run made after your last edit. Answer each question about the goal from the output of those checks, not from memory. If you cannot make progress, end your final message with a line that starts with BLOCKED: and says what is missing. Work outside this checkout is not a blocker: report it as NOT DONE lines and finish the rest.";

/// The tail, byte for byte: the fixed text without its first sentence, with "are the goal" reworded.
const TAIL: &str = "If this task has a lifecycle goal card (.ham/lifecycle/GOAL.md, or the same path with the folder that .ham/records names in place of .ham), its numbered checks show when this goal is met: every check must pass in a run made after your last edit. Answer each question about the goal from the output of those checks, not from memory. If you cannot make progress, end your final message with a line that starts with BLOCKED: and says what is missing. Work outside this checkout is not a blocker: report it as NOT DONE lines and finish the rest.";

/// The most bytes of a prompt that is quoted whole behind the default tail: the bound, less the tail and the empty line.
const ROOM: usize = MAX_GOAL_TEXT - TAIL.len() - 2;

fn stage(vars: &[(&str, &str)]) -> GoalSettings {
    let m: BTreeMap<String, String> = vars
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

fn off() -> GoalOptions {
    GoalOptions {
        prompt_as_goal: Some(false),
        ..GoalOptions::switch(true)
    }
}

/// The paragraph the service adds to the prompt of a resumed run, as `continuation_note` of control-api writes it.
fn continuation(run: &str) -> String {
    format!(
        "{CONTINUATION_MARK}{run}) stopped before the work was done: the session ended. Its work is already in this repository. Read the git log and PROGRESS.md if there is one, check what is done, and carry on until the task is complete."
    )
}

#[test]
fn b869_goal_is_the_prompt_then_the_tail() {
    let g = goal_from_prompt("Fix X.", DEFAULT_GOAL_TEXT).expect("a prompt gives a goal");
    assert_eq!(g, format!("Fix X.\n\n{TAIL}"));
    assert!(
        g.contains(" its numbered checks show when this goal is met"),
        "{g}"
    );
    assert!(g.contains("BLOCKED:"), "{g}");
    assert!(!g.contains("Finish the task you were given."), "{g}");
    assert!(!g.contains("its numbered checks are the goal"), "{g}");
    assert_eq!(TAIL.len(), 541);
    assert_eq!(ROOM, 1457);

    // The prompt is the person's text as typed: only the white space at its two ends goes; its lines, its language and its own empty
    // lines stay.
    let typed =
        "  Corrige el test de inicio de sesi\u{f3}n.\n\n- paso uno\n- paso dos \u{1F600}  \n";
    assert_eq!(
        goal_from_prompt(typed, DEFAULT_GOAL_TEXT).unwrap(),
        format!("{}\n\n{TAIL}", typed.trim())
    );

    // The same through the settings of a run, as `arm` asks: a stage that names nothing and a request with no `goal` member.
    let run = stage(&[]).with_prompt("Fix X.");
    assert!(run.prompt_goal);
    assert_eq!(run.goal_text, format!("Fix X.\n\n{TAIL}"));
    // `true` says what the default is.
    let said = stage(&[])
        .with_request(&GoalOptions {
            prompt_as_goal: Some(true),
            ..GoalOptions::switch(true)
        })
        .with_prompt("Fix X.");
    assert_eq!(said.goal_text, run.goal_text);
}

#[test]
fn b869_a_prompt_that_does_not_fit_is_named() {
    assert_eq!(
        GOAL_NAMES_PROMPT,
        "The goal is the request that started this run; it is too long to repeat here."
    );
    // Exactly at the bound the prompt is quoted whole.
    let fits = "Z".repeat(ROOM);
    let g = goal_from_prompt(&fits, DEFAULT_GOAL_TEXT).unwrap();
    assert_eq!(g.len(), MAX_GOAL_TEXT);
    assert_eq!(g, format!("{fits}\n\n{TAIL}"));
    // One byte more: the sentence that names the request stands in its place, and no byte of the prompt is in the goal.
    let over = "Z".repeat(ROOM + 1);
    let g = goal_from_prompt(&over, DEFAULT_GOAL_TEXT).unwrap();
    assert_eq!(g, format!("{GOAL_NAMES_PROMPT}\n\n{TAIL}"));
    assert!(!g.contains('Z'), "{g}");

    // Bytes are counted, and no character is cut: two-byte and four-byte characters at the bound.
    let two = "\u{e9}".repeat(ROOM / 2);
    assert_eq!(two.len(), ROOM - 1);
    let g = goal_from_prompt(&two, DEFAULT_GOAL_TEXT).unwrap();
    assert_eq!(g, format!("{two}\n\n{TAIL}"));
    assert_eq!(g.len(), MAX_GOAL_TEXT - 1);
    let two_over = "\u{e9}".repeat(ROOM / 2 + 1);
    assert_eq!(two_over.len(), ROOM + 1);
    let g = goal_from_prompt(&two_over, DEFAULT_GOAL_TEXT).unwrap();
    assert_eq!(g, format!("{GOAL_NAMES_PROMPT}\n\n{TAIL}"));
    let four = "\u{1F600}".repeat(ROOM / 4);
    assert!(
        goal_from_prompt(&four, DEFAULT_GOAL_TEXT)
            .unwrap()
            .starts_with(&four)
    );
    let four_over = "\u{1F600}".repeat(ROOM / 4 + 1);
    assert!(four_over.len() > ROOM);
    assert!(
        goal_from_prompt(&four_over, DEFAULT_GOAL_TEXT)
            .unwrap()
            .starts_with(GOAL_NAMES_PROMPT)
    );

    // The bound counts the prompt without the white space at its ends.
    let padded = format!("   {fits}\n\n");
    assert_eq!(
        goal_from_prompt(&padded, DEFAULT_GOAL_TEXT).unwrap(),
        format!("{fits}\n\n{TAIL}")
    );

    // No composed text is longer than the bound, whatever the prompt's length.
    for n in [1, 100, ROOM - 1, ROOM, ROOM + 1, ROOM + 2, 2_500, 100_000] {
        let g = goal_from_prompt(&"Z".repeat(n), DEFAULT_GOAL_TEXT).unwrap();
        assert!(g.len() <= MAX_GOAL_TEXT, "{n}: {}", g.len());
        assert_eq!(g.starts_with('Z'), n <= ROOM, "{n}");
    }

    // A stage's own long text that starts like the default: where not even the naming sentence fits before its tail, the stage's
    // text stays the goal, so nothing over the bound is ever written.
    let long = format!(
        "{GOAL_FIRST_SENTENCE}{}",
        "b".repeat(MAX_GOAL_TEXT - GOAL_FIRST_SENTENCE.len())
    );
    assert_eq!(long.len(), MAX_GOAL_TEXT);
    assert_eq!(goal_from_prompt(&"Z".repeat(100), &long), None);
    let run = stage(&[("AGENTD_GOAL_TEXT", long.as_str())]).with_prompt(&"Z".repeat(100));
    assert!(!run.prompt_goal);
    assert_eq!(run.goal_text, long);
}

#[test]
fn b869_blank_prompt_switch_off_and_stage_text_keep_todays_goal() {
    // The fixed text did not change, and it starts with the sentence the prompt stands in for.
    assert_eq!(DEFAULT_GOAL_TEXT, FIXED);
    assert_eq!(DEFAULT_GOAL_TEXT.len(), 559);
    assert_eq!(GOAL_FIRST_SENTENCE, "Finish the task you were given. ");
    assert!(DEFAULT_GOAL_TEXT.starts_with(GOAL_FIRST_SENTENCE));

    // 1. A blank prompt.
    for blank in ["", "   ", "\n\t\n"] {
        assert_eq!(
            goal_from_prompt(blank, DEFAULT_GOAL_TEXT),
            None,
            "{blank:?}"
        );
        let run = stage(&[]).with_prompt(blank);
        assert!(!run.prompt_goal, "{blank:?}");
        assert_eq!(run.goal_text, FIXED, "{blank:?}");
    }

    // 2. The switch off: the request's member.
    let switched = stage(&[]).with_request(&off());
    assert!(!switched.prompt_goal);
    let run = switched.with_prompt("Fix X.");
    assert!(!run.prompt_goal);
    assert_eq!(run.goal_text, FIXED);
    // A member that is absent leaves the default, which is on.
    assert!(stage(&[]).prompt_goal);
    assert!(
        stage(&[])
            .with_request(&GoalOptions::switch(true))
            .prompt_goal
    );

    // 3. A stage that names another text keeps that text.
    let named = stage(&[("AGENTD_GOAL_TEXT", "Make the tests pass.")]).with_prompt("Fix X.");
    assert!(!named.prompt_goal);
    assert_eq!(named.goal_text, "Make the tests pass.");
    assert_eq!(goal_from_prompt("Fix X.", "Make the tests pass."), None);
    // The first sentence alone, with no space after it, is another text too.
    assert_eq!(
        goal_from_prompt("Fix X.", "Finish the task you were given."),
        None
    );
}

#[test]
fn b869_folder_note_and_records_off_change_the_tail_only() {
    // The prompt itself names the records folder and holds the sentence about work outside the checkout: both stay as typed.
    let prompt = format!("Move the card from .ham/lifecycle to docs. {OUTSIDE_CHECKOUT_NOTE}");

    // A run that works in the earlier records folder: the tail names that folder, the prompt keeps its own word.
    let mut earlier = stage(&[]);
    earlier.goal_text = goal_text_in(EARLIER_BASE, &earlier.goal_text);
    let run = earlier.with_prompt(&prompt);
    let (head, tail) = run.goal_text.split_once("\n\n").unwrap();
    assert_eq!(head, prompt);
    assert!(
        tail.contains(&format!("{EARLIER_BASE}/lifecycle/GOAL.md")),
        "{tail}"
    );
    assert!(
        tail.contains(&format!(
            "{EARLIER_BASE}/records names in place of {EARLIER_BASE}"
        )),
        "{tail}"
    );
    assert!(!tail.contains(DEFAULT_BASE), "{tail}");
    assert_eq!(tail, TAIL.replace(DEFAULT_BASE, EARLIER_BASE));
    // The prompt keeps the folder it named itself.
    assert!(
        head.contains(&format!("{DEFAULT_BASE}/lifecycle")),
        "{head}"
    );

    // The sentence about work outside the checkout switched off: it leaves the tail, and the prompt keeps its own.
    let quiet = stage(&[])
        .with_request(&GoalOptions {
            outside_checkout_note: Some(false),
            ..GoalOptions::switch(true)
        })
        .with_prompt(&prompt);
    let (head, tail) = quiet.goal_text.split_once("\n\n").unwrap();
    assert_eq!(head, prompt);
    assert!(head.contains(OUTSIDE_CHECKOUT_NOTE));
    assert!(!tail.contains(OUTSIDE_CHECKOUT_NOTE), "{tail}");
    assert_eq!(tail, strip_outside_note(TAIL));
    assert_eq!(tail.len(), 447);

    // Records off, or no records folder that can be chosen: the fixed text is what it is in that case, and so is the tail.
    let plain = stage(&[]).with_prompt(&prompt);
    assert_eq!(plain.goal_text, format!("{prompt}\n\n{TAIL}"));
}

#[test]
fn b869_a_resumed_run_has_no_continuation_note_in_its_goal() {
    assert_eq!(
        CONTINUATION_MARK,
        "\n\n---\nThis is a continuation. An earlier run of this task (run "
    );
    let want = format!("Fix X.\n\n{TAIL}");
    // One paragraph (a resumed run) and two (a resume of a resumed run).
    let one = format!("Fix X.{}", continuation("01M7NSQREDB5GXR6N9RTDG1TBJ"));
    assert_eq!(goal_from_prompt(&one, DEFAULT_GOAL_TEXT).unwrap(), want);
    let two = format!(
        "Fix X.{}{}",
        continuation("01M7NSQREDB5GXR6N9RTDG1TBJ"),
        continuation("01M7NSQREDB5GXR6N9RTDG1TBK")
    );
    assert_eq!(goal_from_prompt(&two, DEFAULT_GOAL_TEXT).unwrap(), want);
    assert_eq!(stage(&[]).with_prompt(&two).goal_text, want);

    // A prompt that pastes the paragraph itself gets a goal that ends before it.
    let pasted = format!(
        "Fix X. This is what the last run was told:{} And then do Y.",
        continuation("01M7NSQREDB5GXR6N9RTDG1TBJ")
    );
    assert_eq!(
        goal_from_prompt(&pasted, DEFAULT_GOAL_TEXT).unwrap(),
        format!("Fix X. This is what the last run was told:\n\n{TAIL}")
    );

    // Nothing of the person's is left before the paragraph: the fixed text stays.
    assert_eq!(
        goal_from_prompt(
            &continuation("01M7NSQREDB5GXR6N9RTDG1TBJ"),
            DEFAULT_GOAL_TEXT
        ),
        None
    );

    // Words that only resemble the opening do not cut the prompt.
    let near = "Fix X.\n\n---\nThis is a continuation of the earlier design.";
    assert_eq!(
        goal_from_prompt(near, DEFAULT_GOAL_TEXT).unwrap(),
        format!("{near}\n\n{TAIL}")
    );

    // The bound counts the person's prompt, not the paragraph behind it.
    let long = format!(
        "{}{}",
        "Z".repeat(ROOM),
        continuation("01M7NSQREDB5GXR6N9RTDG1TBJ")
    );
    assert_eq!(
        goal_from_prompt(&long, DEFAULT_GOAL_TEXT).unwrap(),
        format!("{}\n\n{TAIL}", "Z".repeat(ROOM))
    );
}

/// The first prompt of a fresh session, built as the driver builds it, for a run whose user sent two messages to the earlier session.
fn fresh_session_prompt(task: &str) -> String {
    let src = DigestSources {
        task: task.into(),
        git_log: Some("a1b2c3d harness: turn 1".into()),
        changed_files: vec!["src/app.py".into()],
        files_total: 1,
        last_message: Some("I will keep polling the build.".into()),
        stop_outcome: Some("stopped_timeout".into()),
        ..DigestSources::default()
    };
    let mut earlier = Earlier::default();
    earlier.push(1, 1, "use tabs, not spaces");
    earlier.push(1, 1, "skip the Windows build");
    let d = digest(&src, DIGEST_BUDGET_BYTES).with_earlier(&earlier, &src.secrets);
    new_session_prompt(
        &src.task,
        &StopWhy::default(),
        &d,
        None,
        None,
        Path::new("/var/lib/agentd/run1/context"),
    )
}

/// Regression: passes before the change. What a fresh session is told did not change: its first prompt quotes the task and then the
/// user's earlier messages, and holds no sentence of the goal's tail. The goal that is written again for it is the goal of the run:
/// the same prompt gives the same text (the driver test `b869_plugin_state_holds_the_prompt_as_pending_goal` reads both writes).
#[test]
fn b869_a_fresh_session_quotes_task_then_messages_under_the_same_goal() {
    let task = "Build the calculator.";
    let p = fresh_session_prompt(task);
    let at_task = p.find(task).expect("the task is quoted");
    let at_one = p
        .find("use tabs, not spaces")
        .expect("the first message is quoted");
    let at_two = p
        .find("skip the Windows build")
        .expect("the second message is quoted");
    assert!(at_task < at_one && at_one < at_two, "{p}");
    for words in ["its numbered checks", "BLOCKED:", "too long to repeat here"] {
        assert!(!p.contains(words), "{words}: {p}");
    }
}

/// The one-line ask of a forecast before the first edit: the exact words, off
/// unless the stage turns it on, and only in the tail of a goal that is the run's prompt. Nothing reads an answer to it.
#[test]
fn b869_the_one_line_ask_is_off_unless_the_stage_turns_it_on() {
    assert_eq!(
        GOAL_ESTIMATE_ASK,
        "Before your first edit, say in one line how many change-and-test cycles you expect."
    );
    // Off by default, and off for every word that is not a word for on.
    assert!(!stage(&[]).estimate_ask);
    for word in ["off", "0", "false", "no", "disabled", "", "maybe"] {
        assert!(
            !stage(&[("AGENTD_GOAL_ESTIMATE_ASK", word)]).estimate_ask,
            "{word:?}"
        );
    }
    let default = stage(&[]).with_prompt("Fix X.");
    assert_eq!(default.goal_text, format!("Fix X.\n\n{TAIL}"));
    assert!(!default.goal_text.contains("Before your first edit"));

    // On: the sentence is the last one of the tail. The stage's own text does not change.
    for word in ["on", "1", "true", "yes", "enabled", " ON "] {
        assert!(
            stage(&[("AGENTD_GOAL_ESTIMATE_ASK", word)]).estimate_ask,
            "{word:?}"
        );
    }
    let on = stage(&[("AGENTD_GOAL_ESTIMATE_ASK", "on")]);
    assert_eq!(on.goal_text, FIXED);
    assert_eq!(
        on.with_prompt("Fix X.").goal_text,
        format!("Fix X.\n\n{TAIL} {GOAL_ESTIMATE_ASK}")
    );
    // The bound holds with the sentence: the room for a quoted prompt is smaller by the sentence and its space.
    let room = ROOM - GOAL_ESTIMATE_ASK.len() - 1;
    assert_eq!(room, 1373);
    let g = on.with_prompt(&"Z".repeat(room)).goal_text;
    assert_eq!(g.len(), MAX_GOAL_TEXT);
    assert!(g.starts_with('Z') && g.ends_with(GOAL_ESTIMATE_ASK), "{g}");
    let g = on.with_prompt(&"Z".repeat(room + 1)).goal_text;
    assert_eq!(
        g,
        format!("{GOAL_NAMES_PROMPT}\n\n{TAIL} {GOAL_ESTIMATE_ASK}")
    );

    // A goal that is not the prompt gets no such sentence: the switch off, a blank prompt, another stage text.
    assert_eq!(
        on.with_request(&off()).with_prompt("Fix X.").goal_text,
        FIXED
    );
    assert_eq!(on.with_prompt("  ").goal_text, FIXED);
    let named = stage(&[
        ("AGENTD_GOAL_ESTIMATE_ASK", "on"),
        ("AGENTD_GOAL_TEXT", "Make the tests pass."),
    ])
    .with_prompt("Fix X.");
    assert_eq!(named.goal_text, "Make the tests pass.");
}
