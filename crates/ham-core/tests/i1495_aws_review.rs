//! Issue 1495: AWS data review. Bedrock shares no content with a model's provider under any data retention mode, and AWS made the mode
//! `provider_data_share` a legacy mode; new configurations use `aws_review`, in which AWS keeps the inputs and outputs inside AWS for up to 30 days
//! and may review them because the provider requires that review. So `ham` switches an account on `default` or `inherit` to `aws_review`, keeps an
//! account that is already on `aws_review` or on the legacy mode, leaves `none` and a mode it does not know, and every text a user reads says what
//! the agreement means in one sentence ([`MEANING`]) and never that content goes to the provider. The key, the flag, the request member and the
//! error code stay as they were, so no user and no older client has to change anything.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, SUBCOMMANDS, parse};
use ham_core::config::Config;
use ham_core::help::{command_text, top_text};
use ham_core::models::{SharingRefusal, builtin, render_models_with};
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{DefaultValue, Key, ROWS};
use ham_core::sharing::{
    Agreement, MEANING, Plan, Put, RUNS_IN, Read, SWITCH_FROM, SWITCH_TO, Survey, Switching,
    ask_again_text, ask_text, declined, leave_line, owner_command, plan, settle, stored_stop,
    switched_line,
};
use serde_json::Value;

const NAME: &str = "Claude Fable 5.2";
const ID: &str = "global.anthropic.claude-fable-5-2";
const ACCOUNT: &str = "111122223333";
const REGION: &str = "us-east-1";

/// What no text a user reads may say: that the content goes to the provider, the old shorthand, or the old name of the agreement.
const FORBIDDEN: [&str; 3] = ["go to the model's provider", "3P", "provider data sharing"];

fn survey(m: &str) -> Survey {
    Survey {
        region: REGION.into(),
        caller_arn: Some(format!("arn:aws:sts::{ACCOUNT}:assumed-role/Dev/someone")),
        stage_account: Some(ACCOUNT.into()),
        read: Read::Mode(m.into()),
    }
}

fn refusal() -> SharingRefusal {
    SharingRefusal {
        id: ID.into(),
        name: NAME.into(),
    }
}

/// The forbidden phrases in `text`: "3P" as written, the others in any case.
fn forbidden_in(text: &str) -> Vec<&'static str> {
    let lower = text.to_lowercase();
    FORBIDDEN
        .iter()
        .copied()
        .filter(|f| {
            if *f == "3P" {
                text.contains(f)
            } else {
                lower.contains(&f.to_lowercase())
            }
        })
        .collect()
}

// ---- the mode ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn i1495_default_and_inherit_are_switched_to_aws_review() {
    assert_eq!(SWITCH_TO, "aws_review");
    assert_eq!(SWITCH_FROM, ["default", "inherit"]);
    for from in ["default", "inherit"] {
        let s = survey(from);
        let p = plan(&s);
        assert_eq!(
            p,
            Plan::Switch {
                account: ACCOUNT.into(),
                from: from.into()
            }
        );
        let q = ask_text(NAME, ID, &s, &p);
        assert!(q.contains(&format!("from {from} to aws_review")), "{q}");
    }
}

#[test]
fn i1495_aws_review_and_the_legacy_mode_are_kept_as_they_are() {
    assert_eq!(RUNS_IN, ["provider_data_share", "aws_review"]);
    for m in ["provider_data_share", "aws_review"] {
        assert_eq!(plan(&survey(m)), Plan::Keep { mode: m.into() }, "{m}");
    }
}

#[test]
fn i1495_none_and_a_mode_ham_does_not_know_are_left_alone() {
    for m in ["none", "AWS_REVIEW", "some_new_mode"] {
        let Plan::Leave { why } = plan(&survey(m)) else {
            panic!("{m} is never switched")
        };
        assert!(why.contains(m), "{why}");
    }
}

#[test]
fn i1495_a_switch_is_settled_only_by_a_mode_that_lets_the_model_run() {
    let cx = Switching {
        name: NAME,
        account: ACCOUNT,
        region: REGION,
        from: "default",
    };
    let put = Put::from_answer(200, br#"{"mode":"aws_review"}"#);
    assert_eq!(
        settle(&put, &Read::Mode("aws_review".into()), &cx),
        Ok("aws_review".to_string())
    );
    let why = settle(&put, &Read::Mode("default".into()), &cx).unwrap_err();
    assert!(why.contains("not aws_review"), "{why}");
    let denied = Put::from_answer(403, br#"{"message":"no"}"#);
    let why = settle(&denied, &Read::Denied, &cx).unwrap_err();
    assert!(why.contains(&owner_command(REGION, "aws_review")), "{why}");
}

// ---- the words --------------------------------------------------------------------------------------------------------------------------

#[test]
fn i1495_the_meaning_says_what_aws_does_and_that_nothing_goes_to_the_provider() {
    assert_eq!(
        MEANING,
        "AWS keeps the prompts and answers of this run inside AWS for up to 30 days and may review them, because the model's provider requires that review; they are not sent to the provider"
    );
    assert!(forbidden_in(MEANING).is_empty(), "{MEANING}");
}

#[test]
fn i1495_the_question_the_refusals_and_the_lines_name_aws_review_and_carry_the_meaning() {
    let s = survey("inherit");
    let p = plan(&s);
    let texts = [
        ("question", ask_text(NAME, ID, &s, &p)),
        ("question again", ask_again_text(NAME, ID, &s, &p)),
        ("refusal of ham", refusal().to_string()),
        ("refusal of the service", refusal().server_message()),
        (
            "switched line",
            switched_line(
                NAME,
                ACCOUNT,
                REGION,
                "inherit",
                SWITCH_TO,
                Agreement::ThisRun,
            ),
        ),
        (
            "leave line",
            leave_line(NAME, REGION, "the read did not answer (timed out)"),
        ),
        ("stored stop", stored_stop(NAME, ACCOUNT, REGION, "default")),
    ];
    for (what, text) in &texts {
        assert!(text.contains("aws_review"), "{what}: {text}");
        assert!(text.contains(MEANING), "{what}: {text}");
        assert!(text.contains("AWS data review"), "{what}: {text}");
        assert!(forbidden_in(text).is_empty(), "{what}: {text}");
        assert!(!text.contains('\n'), "{what}: one line: {text}");
    }
    let no = declined(NAME, ID);
    assert!(no.contains("AWS data review"), "{no}");
    assert!(forbidden_in(&no).is_empty(), "{no}");
}

#[test]
fn i1495_the_setting_is_called_aws_data_review_and_its_help_carries_the_meaning() {
    let r = Key::RunProviderSharing.row();
    assert_eq!(r.label, "AWS data review");
    assert!(
        r.help.starts_with("Agree to AWS data review."),
        "{}",
        r.help
    );
    assert!(r.help.contains(MEANING), "{}", r.help);
    assert!(r.help.contains("aws_review"), "{}", r.help);
}

#[test]
fn i1495_ham_models_marks_the_model_and_says_what_the_review_means() {
    let text = render_models_with(
        &builtin().list(),
        None,
        harness_protocol::common::Engine::DEFAULT,
        &[],
    );
    let line = text.lines().find(|l| l.contains(ID)).unwrap();
    assert!(line.contains("needs AWS data review"), "{line}");
    assert!(text.contains("\nAWS data review:\n"), "{text}");
    assert!(text.contains(MEANING), "{text}");
    assert!(text.contains("to aws_review"), "{text}");
}

#[test]
fn i1495_no_text_a_user_reads_says_that_content_goes_to_the_provider() {
    let mut texts: Vec<(String, String)> = Vec::new();
    for r in ROWS.iter() {
        texts.push((format!("label of {}", r.name), r.label.to_string()));
        texts.push((format!("help of {}", r.name), r.help.to_string()));
    }
    texts.push(("ham --help".into(), top_text()));
    for c in SUBCOMMANDS {
        if let Some(t) = command_text(c) {
            texts.push((format!("ham {c} --help"), t));
        }
    }
    texts.push((
        "ham models".into(),
        render_models_with(
            &builtin().list(),
            None,
            harness_protocol::common::Engine::DEFAULT,
            &[],
        ),
    ));
    texts.push(("refusal of ham".into(), refusal().to_string()));
    texts.push(("refusal of the service".into(), refusal().server_message()));
    let s = survey("default");
    texts.push(("question".into(), ask_text(NAME, ID, &s, &plan(&s))));
    texts.push(("declined".into(), declined(NAME, ID)));
    texts.push((
        "stored stop".into(),
        stored_stop(NAME, ACCOUNT, REGION, "default"),
    ));
    let wrong: Vec<String> = texts
        .iter()
        .filter_map(|(what, t)| {
            let f = forbidden_in(t);
            (!f.is_empty()).then(|| format!("{what}: {f:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- what stays (this one passes on the base too: it pins what must not change) -----------------------------------------------------------

fn start(extra: &[&str]) -> DirectArgs {
    let mut words = vec!["build x", "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    match parse(&words).unwrap().command {
        Command::StartDirect(a) => a,
        other => panic!("not a start: {other:?}"),
    }
}

#[test]
fn i1495_the_key_the_flag_the_member_the_default_and_the_error_code_stay() {
    let r = Key::RunProviderSharing.row();
    assert_eq!(r.name, "run.provider_sharing");
    assert_eq!(r.file, ("run", "provider_sharing"));
    assert_eq!(r.flag, "--provider-sharing on|off");
    assert_eq!(r.wire, Some("providerSharing"));
    assert_eq!(r.default, DefaultValue::Bool(false));
    assert_eq!(refusal().code(), "provider-sharing-required");
    let wire = |extra: &[&str]| -> Value {
        let run =
            resolve_run_settings(&Config::default(), &|_| None, &start(extra), false).unwrap();
        serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
    };
    assert_eq!(
        wire(&["--provider-sharing", "on"])["providerSharing"],
        Value::Bool(true)
    );
    for extra in [&[][..], &["--provider-sharing", "off"][..]] {
        assert!(wire(extra).get("providerSharing").is_none(), "{extra:?}");
    }
}
