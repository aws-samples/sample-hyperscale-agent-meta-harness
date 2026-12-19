//! Issue 1355, review of the per-run silence limit: the composer's Options box takes `--silence-minutes <minutes>` as the command line does.
//! The box's words go through the command parser (`option_words`), the composer's submit reaches the real `submit_direct` through
//! `tui::perform_with_env`, and the start request carries the minutes in seconds as `providerSilenceS`, which control-api stores as sent.
//! The option with no value starts nothing and names its range.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{App, DirectSettings, Effect, Msg, Screen, perform_with_env};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

const ENDPOINT: &str = "/v1/direct/runs";

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        assert!(
            press(app, KeyCode::Char(ch)).is_empty(),
            "typing {ch:?} caused effects"
        );
    }
}

fn ctrl_s(app: &mut App) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

fn draw(app: &App, w: u16, h: u16) -> String {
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

/// The composer with the prompt `think long`, target `--s3-only`, and the focus on the Options box.
fn at_options() -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    type_text(&mut app, "think long");
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // --s3-only
    press(&mut app, KeyCode::Tab); // Repository
    press(&mut app, KeyCode::Tab); // Base ref
    press(&mut app, KeyCode::Tab); // Options
    app
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 3,
        base: Duration::from_millis(10),
    })
}

/// An environment with an empty config folder, so the submit reads no file of the person who runs the tests.
fn empty_env(label: &str) -> impl Fn(&str) -> Option<String> + Sync {
    let root = support::scratch(label);
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    // The closure owns the guard: the folder stays while the environment is read.
    move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.display().to_string()),
        "HOME" => Some(root.display().to_string()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1355fix_the_options_box_sends_its_silence_minutes_as_provider_silence_s() {
    let mut app = at_options();
    type_text(&mut app, "--no-rules --silence-minutes 30");
    let effects = ctrl_s(&mut app);
    let [Effect::SubmitDirect { args, nonce }] = effects.as_slice() else {
        panic!(
            "expected one submit, got {effects:?}; the screen is:\n{}",
            draw(&app, 200, 40)
        );
    };
    assert_eq!(args.silence_minutes, Some(30), "{args:?}");

    let fake = Fake::start_with(true).await;
    let a = api(&fake);
    let dir = support::scratch("d1355fix-composer-silence");
    let env = empty_env("d1355fix-composer-silence-env");
    let msg = perform_with_env(
        &a,
        &dir,
        Effect::SubmitDirect {
            args: args.clone(),
            nonce: nonce.clone(),
        },
        &env,
    )
    .await
    .unwrap();
    let Msg::Started(Ok(started)) = msg else {
        panic!("the run did not start: {msg:?}");
    };
    let posts = fake.mem.posts(ENDPOINT);
    assert_eq!(posts.len(), 1);
    let sent: Value = serde_json::from_slice(&posts[0].body).unwrap();
    assert_eq!(sent["providerSilenceS"], 1_800, "{sent}");
    let stored = fake.mem.stored_request_of(&started.run_id);
    assert_eq!(stored["providerSilenceS"], 1_800, "{stored}");
}

#[test]
fn d1355fix_a_silence_minutes_option_with_no_value_names_the_range_and_starts_nothing() {
    for typed in ["--silence-minutes", "--silence-minutes --goal on"] {
        let mut app = at_options();
        type_text(&mut app, typed);
        let effects = ctrl_s(&mut app);
        assert!(effects.is_empty(), "{typed:?} started a run: {effects:?}");
        let text = draw(&app, 200, 40);
        assert!(
            text.contains("whole minutes from 1 to 60"),
            "{typed:?}:\n{text}"
        );
    }
}
