//! A write of `default_engine` on the Settings screen reaches the Engine box, `/engine` and the composer without a restart, and the Settings screen's
//! model list stays the built-in one while the composer is on Codex, whose list is its own.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::settings::{self, Job, Op};
use ham::tui::{App, DirectSettings, Effect, Msg, Screen};
use ham_core::settings::{Key, ROWS};

/// A scratch config folder for the Settings screen.
struct World {
    root: support::Scratch,
}

impl World {
    fn new(label: &str) -> World {
        let root = support::scratch(label);
        std::fs::create_dir_all(root.join("cfg/ham")).unwrap();
        std::fs::write(root.join("cfg/ham/config.toml"), "configVersion = 1\n").unwrap();
        World { root }
    }

    fn env(&self) -> impl Fn(&str) -> Option<String> + '_ {
        move |k: &str| (k == "XDG_CONFIG_HOME").then(|| self.root.join("cfg").display().to_string())
    }

    fn read(&self) -> String {
        std::fs::read_to_string(self.root.join("cfg/ham/config.toml")).unwrap()
    }
}

fn key(app: &mut App, code: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// What the event loop does with the Settings effects: `perform` runs them against the world and the answer goes back to the app.
fn feed(app: &mut App, w: &World, effects: Vec<Effect>) {
    let env = w.env();
    for e in effects {
        if let Effect::Settings(job) = e {
            let done = settings::perform(&env, job);
            app.update(Msg::Settings(done));
        }
    }
}

/// One write of the Settings screen, as its Enter hands it to the event loop.
fn write(app: &mut App, w: &World, key: Key, value: &str) {
    feed(
        app,
        w,
        vec![Effect::Settings(Job::Apply {
            key,
            op: Op::Set(value.to_string()),
        })],
    );
}

/// The label of a row of the Settings screen (`   Model   ...` or ` ▶ Model   ...`).
fn row_label(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix(" ▶ ")
        .or_else(|| line.strip_prefix("   "))?;
    let label = rest.split("  ").next()?.trim_end();
    (!label.is_empty() && !label.starts_with(' ')).then(|| label.to_string())
}

fn settings_screen(app: &App) -> String {
    chatfx::screen(app, 120, 90)
}

#[test]
fn d524pfix_a_settings_write_reaches_the_engine_box_and_the_settings_models_stay_built_in() {
    let w = World::new("d524pfix-settings");
    let mut app = App::new_direct(
        "n".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    app.set_now(1_792_000_000);
    let effects = key(&mut app, KeyCode::Char('s'));
    assert_eq!(app.screen(), Screen::Settings);
    feed(&mut app, &w, effects);
    write(&mut app, &w, Key::DefaultEngine, "codex");
    assert!(
        w.read().contains("defaultEngine = \"codex\""),
        "{}",
        w.read()
    );
    // Back on the Runs list, the New run screen opens on Codex, the choice just written.
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    let shown = chatfx::screen(&app, 160, 40);
    assert_eq!(app.composer_engine(), "codex", "{shown}");

    // The composer was left on Codex; the Settings screen's model list is still the built-in one.
    key(&mut app, KeyCode::Esc);
    assert_ne!(app.screen(), Screen::Composer);
    let effects = key(&mut app, KeyCode::Char('s'));
    assert_eq!(app.screen(), Screen::Settings);
    feed(&mut app, &w, effects);
    key(&mut app, KeyCode::Home);
    let mut found = false;
    for _ in 0..(ROWS.len() + 8) {
        let marked = settings_screen(&app)
            .lines()
            .find(|l| l.contains('▶'))
            .unwrap_or_default()
            .to_string();
        if row_label(&marked).as_deref() == Some("Model") {
            found = true;
            break;
        }
        key(&mut app, KeyCode::Down);
    }
    assert!(found, "{}", settings_screen(&app));
    assert!(key(&mut app, KeyCode::Enter).is_empty());
    let shown = settings_screen(&app);
    for m in ham_core::models::builtin()
        .models()
        .iter()
        .filter(|m| m.selectable())
    {
        assert!(
            shown.contains(&m.name),
            "{} is not listed:\n{shown}",
            m.name
        );
    }
}
