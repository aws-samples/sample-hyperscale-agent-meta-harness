//! Issue 763: `ham risk record <runId> <accept|override|revert> [--reason <text>] [--hotfix-run <runId>]` and `ham risk calibration`. The
//! parser refuses an override or a revert without a reason before any call, in the service's words; the registry says `record` changes the
//! stage and `calibration` reads; the gate of the calibration is two settings of the `[risk]` table with no default
//! (`risk.gate_min_cases`, `risk.gate_min_agreement_percent`), off until both are set, enforcing nothing.
#![allow(clippy::unwrap_used)]

use ham_core::command::{SUBCOMMANDS, parse};
use ham_core::config::parse_config;
use ham_core::registry::{EffectClass, Effects, class_of, effects_of, subcommand};

const RUN: &str = "01M5A2R7K3000000000000000R";
const LATER: &str = "01M5A2R7K3000000000000000S";

fn usage(args: &[&str]) -> String {
    parse(args).unwrap_err().to_string()
}

#[test]
fn i763_risk_is_a_subcommand_with_two_forms_whose_argv_reads_back() {
    assert!(SUBCOMMANDS.contains(&"risk"), "{SUBCOMMANDS:?}");
    for args in [
        vec!["risk", "record", RUN, "accept"],
        vec![
            "risk",
            "record",
            RUN,
            "override",
            "--reason",
            "a protected flow",
        ],
        vec![
            "risk",
            "record",
            RUN,
            "revert",
            "--reason",
            "hotfixed",
            "--hotfix-run",
            LATER,
        ],
        vec!["risk", "calibration"],
    ] {
        let inv = parse(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{args:?}");
    }
    assert!(parse(&["risk", "calibration", "--json"]).unwrap().json);
    assert!(
        parse(&["--json", "risk", "record", RUN, "accept"])
            .unwrap()
            .json
    );
}

#[test]
fn i763_an_override_or_a_revert_without_a_reason_is_refused_before_any_call() {
    for kind in ["override", "revert"] {
        for extra in [vec![], vec!["--reason", ""], vec!["--reason", "  "]] {
            let mut args = vec!["risk", "record", RUN, kind];
            args.extend(extra.iter().copied());
            assert_eq!(
                usage(&args),
                "usage: a reason is required for an override or a revert",
                "{args:?}"
            );
        }
    }
    assert!(parse(&["risk", "record", RUN, "accept"]).is_ok());
}

#[test]
fn i763_an_unknown_word_a_bad_run_and_a_bad_hotfix_run_are_refused() {
    for args in [
        vec!["risk"],
        vec!["risk", "approve"],
        vec!["risk", "record", RUN],
        vec!["risk", "record", RUN, "approve"],
        vec!["risk", "record", "not-a-run", "accept"],
        vec![
            "risk",
            "record",
            RUN,
            "revert",
            "--reason",
            "r",
            "--hotfix-run",
            "x",
        ],
        vec![
            "risk",
            "record",
            RUN,
            "revert",
            "--reason",
            "r",
            "--hotfix-run",
            RUN,
        ],
        vec!["risk", "calibration", RUN],
        vec!["risk", "record", RUN, "accept", "--other"],
    ] {
        let e = usage(&args);
        assert!(e.starts_with("usage: "), "{args:?}: {e}");
    }
}

#[test]
fn i763_record_changes_the_stage_and_calibration_reads() {
    let entry = subcommand("risk").expect("risk is a registry entry");
    assert!(entry.help.len() <= 80, "{}", entry.help);
    assert_eq!(
        class_of(&parse(&["risk", "record", RUN, "accept"]).unwrap().command),
        EffectClass::ChangesRun
    );
    assert_eq!(
        effects_of(&parse(&["risk", "record", RUN, "accept"]).unwrap().command),
        Effects::REMOTE_MUTATION
    );
    assert_eq!(
        class_of(&parse(&["risk", "calibration"]).unwrap().command),
        EffectClass::ReadOnly
    );
    assert_eq!(
        effects_of(&parse(&["risk", "calibration"]).unwrap().command),
        Effects::NONE
    );
}

#[test]
fn i763_help_names_both_forms_their_options_and_that_nothing_is_enforced() {
    let text = ham_core::help::command_text("risk").expect("help for risk");
    for want in [
        "ham risk record <runId> <accept|override|revert>",
        "--reason <text>",
        "--hotfix-run <runId>",
        "ham risk calibration",
        "--json",
        "risk.gate_min_cases",
        "risk.gate_min_agreement_percent",
        "enforces nothing",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
}

#[test]
fn i763_the_gate_settings_are_a_risk_table_with_no_default_and_their_bounds() {
    let cfg = parse_config(
        "configVersion = 1\n[risk]\ngate_min_cases = 20\ngate_min_agreement_percent = 90\n",
    )
    .unwrap();
    let text = format!("{cfg:?}");
    assert!(text.contains("gate_min_cases: Some(20)"), "{text}");
    assert!(
        text.contains("gate_min_agreement_percent: Some(90)"),
        "{text}"
    );
    for bad in [
        "[risk]\ngate_min_cases = 0\n",
        "[risk]\ngate_min_cases = 1001\n",
        "[risk]\ngate_min_agreement_percent = 101\n",
        "[risk]\nunknown = 1\n",
    ] {
        assert!(
            parse_config(&format!("configVersion = 1\n{bad}")).is_err(),
            "{bad}"
        );
    }
    for good in [
        "[risk]\ngate_min_cases = 1000\n",
        "[risk]\ngate_min_agreement_percent = 0\n",
    ] {
        assert!(
            parse_config(&format!("configVersion = 1\n{good}")).is_ok(),
            "{good}"
        );
    }
}

// ---- the lines of ham risk and ham watch (crate::risk_decision) ----

use ham_core::risk_decision::{Gate, calibration_lines, gate_line, history_lines, line};
use ham_core::settings::{DefaultValue, Key, Kind};
use harness_protocol::risk_decision::{
    MAX_CALIBRATION_RUNS, RiskCalibrationResponse, RiskDecisionHistory, RiskDecisionKind,
    RiskDecisionView,
};

fn principal() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Reviewer/alice",
        harness_protocol::target::E2E_ACCOUNT
    )
}

fn view(kind: RiskDecisionKind, reason: Option<&str>) -> RiskDecisionView {
    RiskDecisionView {
        decision_id: "01M5A2R7K3000000000000000D".into(),
        decision: kind,
        reason: reason.map(str::to_string),
        hotfix_run_id: None,
        principal_arn: principal(),
        decided_at: "2026-12-16T17:00:00.000Z".into(),
        report_disposition: "human-led".into(),
        report_head_sha: "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b".into(),
    }
}

fn counts(cases: u32, agreed: u32, partial: bool) -> RiskCalibrationResponse {
    let mut c = RiskCalibrationResponse {
        cases,
        agreed,
        overridden: cases - agreed,
        runs_read: cases + 1,
        partial,
        ..Default::default()
    };
    if cases > 0 {
        c.agreement_rate = Some(f64::from(agreed) / f64::from(cases));
    }
    c
}

#[test]
fn i763_the_watch_line_names_the_word_the_caller_the_time_the_report_and_the_reason() {
    assert_eq!(
        line(&view(
            RiskDecisionKind::Override,
            Some("a protected flow\nmore detail")
        )),
        format!(
            "risk decision: override by {} at 2026-12-16T17:00:00.000Z (report: human-led): a protected flow...",
            principal()
        )
    );
    assert_eq!(
        line(&view(RiskDecisionKind::Accept, None)),
        format!(
            "risk decision: accept by {} at 2026-12-16T17:00:00.000Z (report: human-led)",
            principal()
        )
    );
    let mut revert = view(RiskDecisionKind::Revert, Some("hotfixed"));
    revert.hotfix_run_id = Some("01M5A2R7K3000000000000000S".into());
    assert!(
        line(&revert).ends_with(", hotfix run 01M5A2R7K3000000000000000S: hotfixed"),
        "{}",
        line(&revert)
    );
    // A long reason is cut at a word; an escape sequence never reaches the terminal.
    let long = format!("{} \u{1b}[31mred", "word ".repeat(60));
    let l = line(&view(RiskDecisionKind::Override, Some(&long)));
    assert!(l.ends_with("...") && !l.contains('\u{1b}'), "{l}");
    assert!(l.len() < 400, "{}", l.len());
}

#[test]
fn i763_more_and_unread_add_one_line_and_an_empty_history_none() {
    let one = RiskDecisionHistory {
        decisions: vec![view(RiskDecisionKind::Accept, None)],
        more: false,
        unread: false,
    };
    assert_eq!(history_lines(&one).len(), 1);
    let more = RiskDecisionHistory {
        more: true,
        ..one.clone()
    };
    assert_eq!(
        history_lines(&more)[1],
        "risk decisions: older ones are not shown"
    );
    let unread = RiskDecisionHistory {
        decisions: vec![],
        more: false,
        unread: true,
    };
    assert!(
        history_lines(&unread)[0].contains("could not read"),
        "{:?}",
        history_lines(&unread)
    );
    assert!(history_lines(&RiskDecisionHistory::default()).is_empty());
}

#[test]
fn i763_the_gate_is_off_until_both_settings_are_set_then_met_or_not_met() {
    let c = counts(20, 19, false);
    assert!(gate_line(Gate::default(), &c).starts_with("activation gate: not set"));
    let only_cases = Gate {
        min_cases: Some(10),
        min_agreement_percent: None,
    };
    assert_eq!(
        gate_line(only_cases, &c),
        "activation gate: not set (risk.gate_min_agreement_percent is missing)"
    );
    let only_agreement = Gate {
        min_cases: None,
        min_agreement_percent: Some(90),
    };
    assert_eq!(
        gate_line(only_agreement, &c),
        "activation gate: not set (risk.gate_min_cases is missing)"
    );
    let gate = Gate {
        min_cases: Some(20),
        min_agreement_percent: Some(95),
    };
    assert!(gate_line(gate, &c).starts_with("activation gate: met (needs 20 cases and 95% agreement; has 20 cases and 95% agreement)"), "{}", gate_line(gate, &c));
    assert!(gate_line(gate, &counts(19, 19, false)).starts_with("activation gate: not met"));
    // 2 of 3 is 66.67%: the shown percent rounds down to 66, and 67% is not met while 66% is, compared without rounding.
    let two_of_three = counts(3, 2, false);
    let g = |a| Gate {
        min_cases: Some(3),
        min_agreement_percent: Some(a),
    };
    assert!(gate_line(g(67), &two_of_three).starts_with("activation gate: not met"));
    assert!(gate_line(g(66), &two_of_three).starts_with("activation gate: met"));
    assert_eq!(
        gate_line(gate, &counts(20, 19, true)),
        "activation gate: incomplete (the report is partial)"
    );
    // 0% agreement at 0 cases is no case: not met.
    let zero = Gate {
        min_cases: Some(1),
        min_agreement_percent: Some(0),
    };
    assert!(gate_line(zero, &counts(0, 0, false)).starts_with("activation gate: not met"));
    assert!(gate_line(gate, &c).ends_with("it enforces nothing"));
}

#[test]
fn i763_the_calibration_lines_print_the_counts_the_rate_and_the_gate() {
    let lines = calibration_lines(Gate::default(), &counts(4, 3, true));
    assert_eq!(
        lines[0],
        "runs read 5, with a risk decision 4: 3 accept, 1 override, 0 revert"
    );
    assert!(lines[1].starts_with("agreement: 75%"), "{lines:?}");
    assert!(lines[2].starts_with("partial:"), "{lines:?}");
    assert!(
        lines[3].starts_with("activation gate: not set"),
        "{lines:?}"
    );
    assert!(
        calibration_lines(Gate::default(), &counts(0, 0, false))[1].starts_with("agreement: no")
    );
}

#[test]
fn i763_the_two_rows_have_no_default_and_bounds_from_the_constants() {
    let cases = Key::lookup("risk.gate_min_cases").expect("a row");
    let agreement = Key::lookup("risk.gate_min_agreement_percent").expect("a row");
    for key in [cases, agreement] {
        let row = key.row();
        assert_eq!(row.default, DefaultValue::Absent);
        assert_eq!(row.wire, None);
        assert_eq!(row.file.0, "risk");
    }
    assert!(
        matches!(cases.row().kind, Kind::Number { min: 1, max, .. } if max == MAX_CALIBRATION_RUNS)
    );
    assert!(matches!(
        agreement.row().kind,
        Kind::Number {
            min: 0,
            max: 100,
            ..
        }
    ));
    assert_eq!(Key::EnginePreview as usize + 1, cases as usize);
    assert_eq!(cases as usize + 1, agreement as usize);
    assert_eq!(agreement as usize + 1, Key::UiKeyboardEnhancement as usize);
    let cfg = parse_config(
        "configVersion = 1\n[risk]\ngate_min_cases = 20\ngate_min_agreement_percent = 90\n",
    )
    .unwrap();
    assert_eq!(
        Gate::of(&cfg),
        Gate {
            min_cases: Some(20),
            min_agreement_percent: Some(90)
        }
    );
    assert_eq!(
        Gate::of(&ham_core::config::Config::default()),
        Gate::default()
    );
}
