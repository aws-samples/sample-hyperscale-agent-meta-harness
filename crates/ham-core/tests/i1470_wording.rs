//! Issue 1470: three wording gaps. A backend whose profile cannot be used gets the sentence that says what to check
//! (`with_profile_fix`), and the banner of `ham runs` keeps its base words byte for byte. The worker's next-step sentence is read from a
//! stop's words (`next_step_sentence`). The goal-loop card of a run started with files `ham` uploaded leads with `ham continue` and the
//! same `--attach`, and names no `ham resume`. It knows the run had uploads from the worker's sentence or from the summary's count
//! (`RunView::with_uploads`). Every other card keeps the base lines.
#![allow(clippy::unwrap_used)]

use ham_core::backends::{
    BackendInfo, BackendView, Health, NO_REGION_WORDS, SDK_NOT_USABLE_WORDS, with_profile_fix,
};
use ham_core::goal_card::next_step_sentence;
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const FIX: &str = "; check awsProfile and region of this backend in config.toml";
const RUN: &str = "01MC4T9N6F1ZK8E5G0H7S2RVWX";
const FIRST: &str = "The harness ended the run: Cline made no progress in 30 tool calls in a row: no file changed and no new text appeared.";
const CONTINUE: &str = "ham continue 01MC4T9N6F1ZK8E5G0H7S2RVWX '<what Cline should do next>'";
const UPLOAD_LINE: &str =
    "ham continue 01MC4T9N6F1ZK8E5G0H7S2RVWX '<what Cline should do next>' --attach '<file>'";
const UPLOAD_WORDS: &str = "This run was started with files that ham uploaded, which a resume cannot bring to a new run; ham continue with the same --attach options continues it and uploads the files again:";

fn resume_sentence() -> String {
    format!("Next: ham resume {RUN}.")
}

fn upload_sentence() -> String {
    format!(
        "Next: ham continue {RUN} '<prompt>' with the same --attach continues it and uploads the files again."
    )
}

fn old_sentence() -> String {
    format!("Next: ham pull {RUN} or ham continue {RUN} '<prompt>'.")
}

// ---- ham doctor and ham runs -------------------------------------------------------------------------------------------------------

#[test]
fn i1470_with_profile_fix_adds_the_sentence_to_a_profile_that_cannot_be_used() {
    let mut texts: Vec<String> = SDK_NOT_USABLE_WORDS
        .iter()
        .map(|w| format!("AWS credentials: {w}: profile `nowhere` was not defined"))
        .collect();
    texts.push(format!(
        "AWS credentials: {NO_REGION_WORDS}set region in config.toml, AWS_REGION, or the profile's region"
    ));
    for text in texts {
        let fixed = with_profile_fix(&text);
        assert_eq!(fixed, format!("{text}{FIX}"), "{text}");
        assert_eq!(fixed.matches(FIX).count(), 1, "{fixed}");
    }
}

/// Guard, green on the base too: a lapsed sign-in keeps its words.
#[test]
fn i1470_with_profile_fix_keeps_a_lapsed_sign_in_as_it_is() {
    for lapsed in [
        "the credentials expired at 2026-12-09T17:00:00Z. Run: aws sso login --profile work",
        "an error occurred while loading credentials: Error when retrieving token from sso: Token has expired and refresh failed",
        "the sign-in has lapsed; sign in again",
    ] {
        assert_eq!(with_profile_fix(lapsed), lapsed);
    }
}

fn banner(fix: &str) -> Vec<String> {
    BackendView {
        backends: vec![BackendInfo {
            alias: "spare".into(),
            health: Health::SignedOut { fix: fix.into() },
            version: None,
            stale: false,
            customer_content: false,
            profile: Some("nowhere".into()),
        }],
    }
    .banners()
}

/// Guard, green on the base too: the banners of `ham runs` are the base's, byte for byte.
#[test]
fn i1470_the_banners_of_ham_runs_are_the_bases_byte_for_byte() {
    assert_eq!(
        banner("the credential provider was not enabled: profile `nowhere` was not defined"),
        [
            "spare: profile not usable: the credential provider was not enabled: profile `nowhere` was not defined; check awsProfile and region of this backend in config.toml"
        ]
    );
    assert_eq!(
        banner("AWS credentials: no Region: set region in config.toml"),
        [
            "spare: profile not usable: AWS credentials: no Region: set region in config.toml; check awsProfile and region of this backend in config.toml"
        ]
    );
    assert_eq!(
        banner("the sign-in has lapsed; sign in again"),
        ["spare: sign in needed: the sign-in has lapsed; sign in again"]
    );
}

// ---- the next-step sentence --------------------------------------------------------------------------------------------------------

#[test]
fn i1470_next_step_sentence_reads_each_workers_sentence_whole() {
    for sentence in [resume_sentence(), upload_sentence(), old_sentence()] {
        for text in [
            format!("{FIRST} {sentence}"),
            format!("{FIRST} {sentence} CPU busy at 30 percent."),
        ] {
            assert_eq!(
                next_step_sentence(&text).as_deref(),
                Some(sentence.as_str()),
                "{text}"
            );
        }
    }
}

/// Guard, green on the base's stub too: a text without the sentence gives none.
#[test]
fn i1470_next_step_sentence_is_none_without_one() {
    for text in [
        FIRST,
        "",
        "The harness ended the run: 5 rounds in a row changed no file.",
    ] {
        assert_eq!(next_step_sentence(text), None, "{text}");
    }
}

// ---- the card ----------------------------------------------------------------------------------------------------------------------

fn event(n: u32, ty: &str, authority: &str, value: Value) -> Envelope {
    let mut v = json!({
        "schemaVersion": 1, "eventId": format!("01MC4T9N6F1ZK8E5G0H7{n:06}"), "runId": RUN, "seq": n, "ts": "2026-12-20T09:00:00Z",
        "type": ty, "authority": authority, "payload": {"kind": "inline", "value": value}
    });
    if authority == "agent" {
        v["agentId"] = json!("direct");
    }
    serde_json::from_value(v).unwrap()
}

/// A run on the Cline engine that a brake of `rule` ended with `text`, then, when `status` is given, the harness's end of it.
fn view(rule: &str, text: &str, status: Option<&str>) -> RunView {
    let mut s = RunState::new(RUN);
    s.apply(event(
        1,
        "session.started",
        "harness",
        json!({"agentId": "direct", "engine": "cline", "modelId": "m"}),
    ));
    s.apply(event(
        2,
        "turn.progress",
        "agent",
        json!({"turn": 1, "kind": "goal-loop", "phase": "brake", "rule": rule, "text": text, "filesChanged": 2}),
    ));
    if let Some(st) = status {
        s.apply(event(
            3,
            "goal.status",
            "harness",
            json!({"status": st, "phase": "delivering"}),
        ));
        s.apply(event(
            4,
            "run.completed",
            "harness",
            json!({"status": st, "outcome": "stopped_other", "label": "Cline stopped: the harness ended the run (x)", "detail": text}),
        ));
    }
    s.view()
}

fn lines_of(v: RunView) -> Vec<String> {
    v.goal_brake.expect("a brake card").lines(RUN, 76)
}

/// The base's lines of a card that can be resumed: `ham resume <run>`, the exception sentence, then the `ham continue` line.
fn base_resume_lines(lines: &[String], what: &str) {
    let text = lines.join("\n");
    let resume = lines
        .iter()
        .position(|l| l.trim() == format!("ham resume {RUN}"));
    let cont = lines.iter().position(|l| l.trim() == CONTINUE);
    assert!(
        resume.is_some() && cont.is_some() && resume < cont,
        "{what}:\n{text}"
    );
    assert!(
        lines
            .join(" ")
            .contains("A run started with files that ham uploaded is the exception"),
        "{what}:\n{text}"
    );
    assert!(!text.contains("--attach '<file>'"), "{what}:\n{text}");
}

/// The lines of a card of a run started with uploads: no `ham resume`, the sentence, and one `ham continue ... --attach` command, last.
fn upload_lines(lines: &[String], what: &str) {
    let text = lines.join("\n");
    assert!(!text.contains("ham resume"), "{what}:\n{text}");
    assert!(!text.contains("is the exception"), "{what}:\n{text}");
    assert!(lines.join(" ").contains(UPLOAD_WORDS), "{what}:\n{text}");
    let commands: Vec<&str> = lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| l.starts_with("ham continue "))
        .collect();
    assert_eq!(commands, [UPLOAD_LINE], "{what}: one ham continue:\n{text}");
    assert_eq!(
        lines.last().map(|l| l.trim()),
        Some(UPLOAD_LINE),
        "{what}: the command is the last line:\n{text}"
    );
}

#[test]
fn i1470_the_card_of_a_round_stop_whose_sentence_names_attach_leads_with_ham_continue() {
    let text = format!("{FIRST} {} CPU busy at 30 percent.", upload_sentence());
    for status in [None, Some("stalled")] {
        let v = view("round-no-progress", &text, status);
        let card = v.goal_brake.as_ref().unwrap();
        assert!(card.uploaded, "{status:?}");
        assert_eq!(card.headline, FIRST);
        upload_lines(&lines_of(v), &format!("{status:?}"));
    }
}

/// Guard, green on the base too: the resume sentence and the sentence of a v5.73 worker keep the base lines.
#[test]
fn i1470_the_resume_and_the_older_sentences_keep_the_base_lines() {
    for sentence in [resume_sentence(), old_sentence()] {
        for status in [None, Some("stalled")] {
            let v = view(
                "round-no-progress",
                &format!("{FIRST} {sentence} CPU idle."),
                status,
            );
            assert!(!v.goal_brake.as_ref().unwrap().uploaded);
            base_resume_lines(&lines_of(v), &format!("{sentence} {status:?}"));
        }
    }
}

const NO_PROGRESS: [(&str, &str); 4] = [
    (
        "no-progress",
        "The harness ended the run: 5 rounds in a row changed no file.",
    ),
    (
        "text-only-stall",
        "The harness ended the run: 3 rounds in a row had no tool call and changed no file.",
    ),
    (
        "dead-loop",
        "The harness ended the run: the goal loop stopped 2 times in a row with no change to the files in between (the last round ended failed).",
    ),
    ("round-no-progress", FIRST),
];

#[test]
fn i1470_with_uploads_of_two_files_gives_each_no_progress_card_the_upload_lines() {
    for (rule, text) in NO_PROGRESS {
        for status in [None, Some("stalled"), Some("paused")] {
            let v = view(rule, text, status).with_uploads(Some(2));
            upload_lines(&lines_of(v), &format!("{rule} {status:?}"));
        }
    }
}

#[test]
fn i1470_a_known_count_of_none_wins_over_the_workers_words() {
    let text = format!("{FIRST} {}", upload_sentence());
    let v = view("round-no-progress", &text, Some("stalled")).with_uploads(Some(0));
    assert!(!v.goal_brake.as_ref().unwrap().uploaded);
    base_resume_lines(&lines_of(v), "Some(0) beside the upload sentence");
}

/// Guard, green on the base too: no count leaves each card as the events built it.
#[test]
fn i1470_with_uploads_of_none_keeps_the_cards_as_the_events_built_them() {
    for (rule, text) in NO_PROGRESS {
        let built = view(rule, text, Some("stalled"));
        let kept = built.clone().with_uploads(None);
        assert_eq!(kept.goal_brake, built.goal_brake, "{rule}");
        base_resume_lines(&lines_of(kept), rule);
        let zero = built.clone().with_uploads(Some(0));
        base_resume_lines(&lines_of(zero), rule);
    }
}

/// Guard, green on the base too: a run whose status is `complete` gets no resume and the base lines, uploads or not.
#[test]
fn i1470_a_complete_runs_card_is_unchanged() {
    for (rule, text) in NO_PROGRESS {
        let base = lines_of(view(rule, text, Some("complete")));
        let with = lines_of(view(rule, text, Some("complete")).with_uploads(Some(2)));
        assert_eq!(with, base, "{rule}");
        let joined = with.join("\n");
        assert!(!joined.contains("ham resume"), "{joined}");
        assert_eq!(with.last().map(|l| l.trim()), Some(CONTINUE), "{joined}");
    }
}

/// Guard, green on the base too: a count never changes whether a card can be resumed, and a view without a card gets none.
#[test]
fn i1470_with_uploads_never_changes_whether_a_card_can_be_resumed() {
    for (rule, text) in NO_PROGRESS {
        for status in [None, Some("stalled"), Some("complete")] {
            let v = view(rule, text, status);
            let before = v.goal_brake.as_ref().unwrap().resumable();
            let after = v.with_uploads(Some(2)).goal_brake.unwrap().resumable();
            assert_eq!(before, after, "{rule} {status:?}");
        }
    }
    let v = RunState::new(RUN).view().with_uploads(Some(1));
    assert!(v.goal_brake.is_none());
}

/// The engine's own line after `Its words:` is the agent's text, never the harness's next step: a sentence inside it is not read, and it
/// does not mark a card as a run started with uploads.
#[test]
fn i1470_a_next_sentence_inside_the_engines_quoted_words_is_not_the_next_step() {
    let quoted = format!(
        "The harness ended the run: Cline ended 2 rounds in a row with the same last line. Rule: blocked-twice. Its words: \"BLOCKED: {} CPU idle.\"",
        upload_sentence()
    );
    assert_eq!(next_step_sentence(&quoted), None, "{quoted}");
    let v = view("round-no-progress", &quoted, Some("stalled"));
    assert!(!v.goal_brake.as_ref().unwrap().uploaded);
    base_resume_lines(&lines_of(v), "a quoted upload sentence");
    // The harness's own sentence before the quote is still read.
    let both = format!(
        "{FIRST} {} Its words: \"{}\"",
        resume_sentence(),
        upload_sentence()
    );
    assert_eq!(next_step_sentence(&both), Some(resume_sentence()));
}
