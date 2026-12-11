//! The windows of the OpenCode rows of the four OpenAI models. Bedrock accepted an input of 921,663 tokens for GPT-6.1 Sol and
//! GPT-6 Astra and of 921,553 tokens for GPT-6.2 Sol and GPT-6.2 Astra, and refused a larger one. agentd tells OpenCode a row's
//! `contextTokens` as `limit.context` and its `maxOutputTokens` as `limit.output`; the engine's own model list adds `limit.input` 922,000
//! for GPT-6.1 Sol and GPT-6 Astra (none for the GPT-6.2 models), and the engine uses the smaller of the two. The pinned OpenCode (2.2.6)
//! shortens a conversation when the input it counts reaches that figure less the larger of 15 percent of it and 16,000 tokens, whatever
//! the output limit. The summary request of a shortening carries the whole conversation as the turn that crossed the point left it (also
//! past the window; the fault probe showed it for a small transcript only); only its output cap shrinks, down to 1,024 tokens. So the room is the point plus one turn: on 900,000
//! the point is 765,000 and a turn may add up to 156,553 tokens before Bedrock refuses the summary request. When Bedrock refuses it, the
//! engine retries with a cut transcript (case `ocrefuse_summary_*`). The rules come from the engine's code in the pinned binary and from
//! runs of the pinned binaries against the fault probe's fake Bedrock.
//! The rows carry 900,000. The Cline rows of the four models carry 920,000: the Cline fork reads
//! the figure as the most input it may send and shortens at nine tenths of it, whatever the output limit (cases `cl_*`).
#![allow(clippy::unwrap_used)]

use ham_core::models::{self, Model, Models};
use harness_protocol::common::Engine;

/// The four models with the largest input Bedrock accepted for each, in tokens (the measurements behind the Cline rows' windows).
const ACCEPTED: [(&str, u32); 4] = [
    ("us.openai.gpt-6.1-sol", 921_663),
    ("us.openai.gpt-6-astra", 921_663),
    ("us.openai.gpt-6.2-sol", 921_553),
    ("us.openai.gpt-6.2-astra", 921_553),
];
/// The input limit of the engine's own model list for two of the models (GET /api/model of the pinned binary); it has no GPT-6.2 model.
const BUILT_IN_INPUT: [(&str, u32); 2] = [
    ("us.openai.gpt-6.1-sol", 922_000),
    ("us.openai.gpt-6-astra", 922_000),
];
/// OpenCode 2.2.6 keeps this share of the window free: it shortens when the counted input reaches the rest (probe cases `oc_*`).
const FREE_SHARE: f64 = 0.15;
/// ... or at least this many tokens, for a window of at least twice the figure.
const FREE_FLOOR: u32 = 16_000;
/// The smallest output cap the engine gives a summary request (probe cases `ocfit_*`). It is no bound on the input of that request: the
/// request carries the whole conversation, also past the window (cases `ocfit_sol62_w900000_r905000` and `..._r1000000`).
const SUMMARY_OUTPUT_FLOOR: u32 = 1_024;
/// The room kept beside a figure the engine reaches and the input Bedrock accepted: the engine counts the newest messages at four
/// characters a token, which is fewer tokens than code has.
const MARGIN: u32 = 20_000;

fn row<'a>(list: &'a Models, id: &str) -> &'a Model {
    list.models().iter().find(|m| m.id == id).unwrap()
}

fn opencode() -> &'static Models {
    models::builtin_catalog()
        .for_engine(Engine::OPENCODE)
        .unwrap()
}

/// The figure the engine budgets with: the smaller of the row's window and the input limit of its own list.
fn usable(id: &str, window: u32) -> u32 {
    BUILT_IN_INPUT
        .iter()
        .find(|(m, _)| *m == id)
        .map_or(window, |(_, input)| window.min(*input))
}

/// The counted input at which the pinned OpenCode shortens a conversation on that figure.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn opencode_shortens_at(usable: u32) -> u32 {
    let share = (f64::from(usable) * FREE_SHARE).floor() as u32;
    let floor = if usable >= 2 * FREE_FLOOR {
        FREE_FLOOR
    } else {
        0
    };
    usable - share.max(floor)
}

/// The figure less the summary floor: about where the summary request's output cap reaches 1,024 (computed, not measured). It is not the
/// most input OpenCode sends: past it the summary request still carries the whole conversation, so the bound is the point plus one turn
/// (`d897fix_every_opencode_gpt_row_keeps_a_whole_turn_and_the_margin_past_its_point`).
fn opencode_budget_at_summary_floor(usable: u32) -> u32 {
    usable - SUMMARY_OUTPUT_FLOOR
}

#[test]
fn i897_every_opencode_gpt_row_shortens_and_summarises_below_bedrocks_input_limit() {
    for (id, accepted) in ACCEPTED {
        let m = row(opencode(), id);
        let usable = usable(id, m.context_tokens);
        let at = opencode_shortens_at(usable);
        let largest = opencode_budget_at_summary_floor(usable);
        assert!(
            at < accepted,
            "{id}: OpenCode shortens at {at} tokens, Bedrock accepts {accepted}"
        );
        assert!(
            largest + MARGIN <= accepted,
            "{id}: the summary request's output cap reaches 1,024 at {largest} tokens (window {}), Bedrock accepts {accepted}; {MARGIN} tokens of room are kept",
            m.context_tokens
        );
    }
}

/// The room the Cline rows keep between the point where the engine shortens and the input Bedrock refuses (`b864_window.rs`): a whole turn.
const WHOLE_TURN: u32 = 90_000;

#[test]
fn i897_every_opencode_gpt_row_shortens_a_whole_turn_before_bedrocks_input_limit() {
    // A turn that adds a large tool result moves the conversation past the point in one step, and the summary request carries all of it.
    for (id, accepted) in ACCEPTED {
        let at = opencode_shortens_at(usable(id, row(opencode(), id).context_tokens));
        assert!(
            at + WHOLE_TURN < accepted,
            "{id}: OpenCode shortens at {at} tokens, less than {WHOLE_TURN} below the {accepted} Bedrock accepts"
        );
    }
}

#[test]
fn i897_the_rule_reads_the_figures_the_probe_measured() {
    // The probe's edges (the reported input after which the next request was the summary request; the engine adds 9 tokens of its own
    // count, the last answer's output and its estimate of the new tool result): 1,050,000 without a list entry shortened after 892,491
    // reported (GPT-6.2 Sol and Astra, also with an output limit of 32,000), 1,000,000 and 1,050,000 with the entry of 922,000 after
    // 783,691 (GPT-6.1 Sol, GPT-6 Astra), 900,000 after 764,991 (all four).
    assert_eq!(
        opencode_shortens_at(usable("us.openai.gpt-6.2-sol", 1_050_000)),
        892_500
    );
    assert_eq!(
        opencode_shortens_at(usable("us.openai.gpt-6.1-sol", 1_000_000)),
        783_700
    );
    assert_eq!(
        opencode_shortens_at(usable("us.openai.gpt-6-astra", 1_050_000)),
        783_700
    );
    assert_eq!(opencode_shortens_at(900_000), 765_000);
    // Computed, not measured: the figure less the summary floor. A summary request after one large turn kept the whole conversation with an
    // output cap cut to 1,024, also after 905,000 and 1,000,000 reported on a window of 900,000 (cases `ocfit_*`).
    assert_eq!(opencode_budget_at_summary_floor(1_050_000), 1_048_976);
    assert_eq!(opencode_budget_at_summary_floor(900_000), 898_976);
}

/// A count written as the shipped text writes it: 156553 as "156,553".
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What a text about the OpenCode GPT rows must not say: the window of a row less the 1,024-token summary floor, as if it bounded the
/// summary request. The figures come from the rows as they are, so the check holds after a measured change of a window; the wording of
/// the text is free.
fn states_no_window_less_floor(name: &str, text: &str) {
    for (id, _) in ACCEPTED {
        let window = row(opencode(), id).context_tokens;
        let figure = grouped(opencode_budget_at_summary_floor(usable(id, window)));
        assert!(
            !text.contains(&figure),
            "{name}: states {figure}, the window of {id} less 1,024, as a bound OpenCode does not have"
        );
    }
}

#[test]
fn d897fix_every_opencode_gpt_row_keeps_a_whole_turn_and_the_margin_past_its_point() {
    // The summary request carries the conversation as the turn that crossed the point left it, also past the window (probe cases
    // `ocfit_sol62_w900000_r905000` and `ocfit_sol62_w900000_r1000000`): the point, one turn and the room for OpenCode's count of code
    // must fit in the input Bedrock accepted.
    for (id, accepted) in ACCEPTED {
        let window = row(opencode(), id).context_tokens;
        let at = opencode_shortens_at(usable(id, window));
        assert!(
            at < window,
            "{id}: OpenCode shortens at {at}, not below the window {window}"
        );
        assert!(
            at + WHOLE_TURN + MARGIN <= accepted,
            "{id}: OpenCode shortens at {at}; a turn of {WHOLE_TURN} and {MARGIN} of room pass the {accepted} Bedrock accepts"
        );
    }
}

#[test]
fn d897fix_the_catalog_names_no_window_less_the_summary_floor() {
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("../../../engine/catalog/models.json")).unwrap();
    states_no_window_less_floor(
        "engine/catalog/models.json about",
        doc["about"].as_str().unwrap(),
    );
}

#[test]
fn d897fix_the_catalog_rules_name_no_window_less_the_summary_floor() {
    // The catalog rules are kept by the public export; the architecture document and the fault probe are not, so this test reads neither.
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engine/catalog/AGENTS.md");
    let rules =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    states_no_window_less_floor("engine/catalog/AGENTS.md", &rules);
}

#[test]
fn i897_the_opencode_gpt_rows_keep_their_output_limits() {
    for (id, _) in ACCEPTED {
        let want = if id == "us.openai.gpt-6.1-sol" {
            131_072
        } else {
            128_000
        };
        assert_eq!(row(opencode(), id).max_output_tokens, want, "{id}");
    }
}

#[test]
fn i897_the_cline_gpt_rows_keep_920000() {
    // Issue 897: the window at or below the measured input is held by `b862_rows.rs` (GPT-6.2) and `b864_window.rs`
    // (GPT-6.1 Sol, GPT-6 Astra); here the row keeps 920,000.
    for (id, _) in ACCEPTED {
        let m = row(models::builtin(), id);
        assert_eq!(m.context_tokens, 920_000, "{id}");
    }
}
