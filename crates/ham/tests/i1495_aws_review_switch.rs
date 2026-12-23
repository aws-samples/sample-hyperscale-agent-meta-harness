//! Issue 1495: the switch to `aws_review` through the `ham` binary's own code. A start on a model that needs AWS data review, with the user's
//! agreement, in an account on `inherit` asks Bedrock for `aws_review` (never the legacy `provider_data_share`), reads it back and starts with
//! `providerSharing: true` as before; an account already on the legacy mode is kept and nothing is switched. The question of the terminal app,
//! drawn at 80 columns, names `aws_review` and says what the review means; `ham doctor` names `aws_review` in the command for the account owner.
//!
//! The stage is the local `/v1` API (the real control-api handler); the Bedrock control plane is a stand-in that answers the reads and the switch
//! from a script and records what was asked. No call leaves the machine.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::doctor::{SHARING_MODE, sharing_check_of};
use ham::http::{ControlPlane, Response, RetentionAnswer, TransportError};
use ham::tui::{App, DirectSettings, Msg, Screen, SharingAsk, submit_msg_with_env};
use ham_core::command::{Command, DirectArgs, parse};
use ham_core::sharing::{MEANING, Plan, Shown};
use home::{Home, home};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use support::Fake;

const FABLE: &str = "global.anthropic.claude-fable-5-2";
const STARTS: &str = "/v1/direct/runs";
const FORBIDDEN: [&str; 3] = ["go to the model's provider", "3P", "provider data sharing"];

type Answer = Option<Result<RetentionAnswer, TransportError>>;

/// The local stage, and a scripted Bedrock control plane: each read takes the next answer of `reads` (the last one is repeated), the switch
/// answers `put` and records the mode it was asked for.
struct Plane {
    inner: ham::https::HttpsPlane,
    reads: Mutex<VecDeque<Answer>>,
    put: Answer,
    puts: Mutex<Vec<String>>,
}

impl ControlPlane for Plane {
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.inner.call(method, path, headers, body).await
    }

    async fn fetch(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        self.inner.fetch(url, range, if_match).await
    }

    async fn data_retention(&self, _target: Option<&str>) -> Answer {
        let mut q = self.reads.lock().unwrap();
        if q.len() > 1 {
            q.pop_front().unwrap()
        } else {
            q.front().cloned().unwrap_or(None)
        }
    }

    async fn put_data_retention(&self, _target: Option<&str>, mode: &str) -> Answer {
        self.puts.lock().unwrap().push(mode.to_string());
        self.put.clone()
    }
}

fn mode(m: &str) -> Answer {
    Some(Ok(RetentionAnswer {
        region: support::REGION.into(),
        response: Response {
            status: 200,
            body: format!(r#"{{"mode":"{m}","updatedAt":"2026-12-22T00:00:00Z"}}"#).into_bytes(),
            ..Response::default()
        },
    }))
}

struct Stage {
    fake: Arc<Fake>,
    plane: Arc<Plane>,
    api: Api<Plane>,
    home: Home,
}

impl Stage {
    async fn new(label: &str, reads: Vec<Answer>, put: Answer) -> Stage {
        let fake = Fake::start_with(true).await;
        let h = home(&fake, label);
        let inner = ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(support::REGION, support::creds()),
        )
        .unwrap();
        let plane = Arc::new(Plane {
            inner,
            reads: Mutex::new(reads.into()),
            put,
            puts: Mutex::new(Vec::new()),
        });
        let api = Api::new(plane.clone());
        Stage {
            fake,
            plane,
            api,
            home: h,
        }
    }

    async fn submit(&self, args: &DirectArgs) -> Msg {
        let (config, root) = (
            self.home.config.display().to_string(),
            self.home.root.display().to_string(),
        );
        let env = move |k: &str| match k {
            "XDG_CONFIG_HOME" => Some(config.clone()),
            "HOME" => Some(root.clone()),
            _ => None,
        };
        submit_msg_with_env(&self.api, args, "i1495-nonce", None, &env).await
    }

    fn starts(&self) -> Vec<Value> {
        self.fake
            .mem
            .posts(STARTS)
            .iter()
            .map(|p| serde_json::from_slice(&p.body).unwrap())
            .collect()
    }

    fn puts(&self) -> Vec<String> {
        self.plane.puts.lock().unwrap().clone()
    }
}

fn args(agreed: bool) -> DirectArgs {
    let words: Vec<String> = [
        "--prompt",
        "build x",
        "--s3-only",
        "--no-rules",
        "--direct",
        "--model",
        FABLE,
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    let mut a = match parse(&words).unwrap().command {
        Command::StartDirect(a) => a,
        other => panic!("not a start: {other:?}"),
    };
    if agreed {
        a.provider_sharing = Some(true);
    }
    a
}

fn forbidden_in(text: &str) -> Vec<&'static str> {
    FORBIDDEN
        .iter()
        .copied()
        .filter(|f| {
            if *f == "3P" {
                text.contains(f)
            } else {
                text.to_lowercase().contains(&f.to_lowercase())
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1495_an_agreed_start_switches_inherit_to_aws_review_and_sends_the_same_request() {
    let s = Stage::new(
        "i1495-inherit",
        vec![mode("inherit"), mode("aws_review")],
        mode("aws_review"),
    )
    .await;
    let msg = s.submit(&args(true)).await;
    let Msg::StartedWith { note, .. } = msg else {
        panic!("an agreed switch starts the run and says so: {msg:?}")
    };
    assert_eq!(
        s.puts(),
        vec!["aws_review".to_string()],
        "never the legacy mode"
    );
    assert!(note.contains("from inherit to aws_review"), "{note}");
    assert!(note.contains(MEANING), "{note}");
    assert!(forbidden_in(&note).is_empty(), "{note}");
    let starts = s.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["providerSharing"], Value::Bool(true));
    assert_eq!(starts[0]["model"], Value::String(FABLE.into()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1495_an_account_on_the_legacy_mode_is_kept_and_nothing_is_said() {
    let s = Stage::new(
        "i1495-legacy",
        vec![mode("provider_data_share")],
        mode("aws_review"),
    )
    .await;
    let msg = s.submit(&args(true)).await;
    assert!(matches!(msg, Msg::Started(Ok(_))), "{msg:?}");
    assert!(s.puts().is_empty(), "the legacy mode is never switched");
    assert_eq!(s.starts().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1495_the_question_names_aws_review_and_says_what_the_review_means() {
    let s = Stage::new("i1495-ask", vec![mode("default")], mode("aws_review")).await;
    let msg = s.submit(&args(false)).await;
    let Msg::SharingAsk(ask) = msg else {
        panic!("a pick with the setting off asks first: {msg:?}")
    };
    assert!(
        ask.question.contains("needs AWS data review"),
        "{}",
        ask.question
    );
    assert!(ask.question.contains(MEANING), "{}", ask.question);
    assert!(
        ask.question.contains("from default to aws_review"),
        "{}",
        ask.question
    );
    assert!(forbidden_in(&ask.question).is_empty(), "{}", ask.question);
    assert!(s.puts().is_empty() && s.starts().is_empty());
}

fn screen_text(app: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn i1495_the_question_is_drawn_at_80_columns_with_the_new_words() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert_eq!(app.screen(), Screen::Composer);
    let question = format!(
        "Claude Fable 5.2 ({FABLE}) needs AWS data review. ham switches account 111122223333 in us-east-1 from default to aws_review."
    );
    app.update(Msg::SharingAsk(Box::new(SharingAsk {
        args: args(false),
        nonce: "n-0".into(),
        backend: None,
        model: "Claude Fable 5.2".into(),
        id: FABLE.into(),
        question,
        shown: Shown {
            region: "us-east-1".into(),
            account: Some("111122223333".into()),
            plan: Plan::Switch {
                account: "111122223333".into(),
                from: "default".into(),
            },
        },
    })));
    let text = screen_text(&app, 80, 24);
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for want in [
        "AWS data review: y agrees for this run",
        "aws_review",
        "Esc",
    ] {
        assert!(flat.contains(want), "{want:?} missing:\n{text}");
    }
    assert!(forbidden_in(&text).is_empty(), "{text}");
}

#[test]
fn i1495_doctor_names_aws_review_for_the_account_owner() {
    assert_eq!(SHARING_MODE, "aws_review");
    let r = Response {
        status: 200,
        body: br#"{"mode":"default"}"#.to_vec(),
        ..Response::default()
    };
    let c = sharing_check_of("us-east-1", true, Ok(&r));
    assert!(c.warn, "{}", c.detail);
    assert!(
        c.detail.contains(
            "aws bedrock put-account-data-retention --region us-east-1 --mode aws_review"
        ),
        "{}",
        c.detail
    );
    assert!(c.detail.contains("AWS data review"), "{}", c.detail);
    for (m, on) in [
        ("aws_review", true),
        ("provider_data_share", true),
        ("none", false),
    ] {
        let r = Response {
            status: 200,
            body: format!(r#"{{"mode":"{m}"}}"#).into_bytes(),
            ..Response::default()
        };
        let c = sharing_check_of("us-east-1", on, Ok(&r));
        assert!(forbidden_in(&c.detail).is_empty(), "{m}: {}", c.detail);
    }
}

/// The question as `ask_text` words it (with [`MEANING`] and the switch), not a stand-in, drawn at 80x24 and 120x40: every word of it and the
/// keys are on the screen.
#[test]
fn i1495_the_real_question_is_whole_with_its_keys_at_80x24_and_120x40() {
    use ham_core::sharing::{Read, Survey, ask_text, plan};
    let s = Survey {
        region: "us-east-1".into(),
        caller_arn: Some("arn:aws:sts::111122223333:assumed-role/Dev/someone".into()),
        stage_account: Some("111122223333".into()),
        read: Read::Mode("default".into()),
    };
    let p = plan(&s);
    let question = ask_text("Claude Fable 5.2", FABLE, &s, &p);
    for (w, h) in [(80, 24), (120, 40)] {
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        app.update(Msg::SharingAsk(Box::new(SharingAsk {
            args: args(false),
            nonce: "n-0".into(),
            backend: None,
            model: "Claude Fable 5.2".into(),
            id: FABLE.into(),
            question: question.clone(),
            shown: Shown::of(&s),
        })));
        let text = screen_text(&app, w, h);
        let flat = text
            .replace('│', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let words = question.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(&words),
            "{w}x{h}: the question is cut:\n{text}"
        );
        assert!(
            flat.contains("y agrees for this run") && flat.contains("Esc"),
            "{w}x{h}:\n{text}"
        );
    }
}
