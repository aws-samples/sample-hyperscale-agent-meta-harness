//! Issue 520, the keys of the panel of prompt help in the prompt view. In the prompt view of the New run screen, Esc on that panel drops the
//! ask and leaves the person in the prompt view, so the panel's keys line there says `Esc back to your prompt`, never `Esc back to the
//! form`; the form keeps its own words. The README's `run.prompt_help` row and the user guide's prompt help section do not send Esc back
//! to the form, and the guide's New run section does not say the asks sit under the Prompt box as they do on the form. The same facts in
//! the feature list and the glossary, which the public export leaves out, are held by a Python test of the docs set.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ham::tui::{App, ComposerView, DirectSettings, Effect, HelpAnswer, Msg, Screen, help_panel};
use ham_core::config::NewRunLayout;
use ham_core::models::ModelPrefs;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::Instant;

/// The keys line of a whole suggestion in the prompt view.
const PROMPT_KEYS: &str = "Enter send yours · s send the suggestion · Esc back to your prompt";

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn screen_text(app: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        let mut line = String::new();
        let mut x = 0;
        while x < w {
            let sym = buf[(x, y)].symbol();
            line.push_str(sym);
            x += (ratatui::text::Span::raw(sym).width() as u16).max(1);
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// The New run screen in `layout` with `make it faster` typed and the panel of prompt help up with a short suggestion.
fn panel_up(layout: NewRunLayout) -> App {
    let mut app = App::new_direct(
        "nonce-1".into(),
        Some("cc:hamh-e2e-python-calc".into()),
        DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        },
    );
    app.set_new_run_layout(layout);
    app.set_prompt_help(true);
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    for ch in "make it faster".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    let fx = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let id = match fx.as_slice() {
        [Effect::PromptHelp { id, .. }] => *id,
        other => panic!("Ctrl-S did not ask the helper: {other:?}"),
    };
    app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::Suggestion("Make the parser faster and add a benchmark.".into()),
    });
    app
}

#[test]
fn d520bfix_the_prompt_views_panel_keys_say_esc_back_to_your_prompt() {
    let mut app = panel_up(NewRunLayout::Prompt);
    let text = screen_text(&app, 80, 24);
    assert!(text.contains(help_panel::TITLE), "{text}");
    assert_eq!(text.lines().last(), Some(PROMPT_KEYS), "{text}");
    assert!(!text.contains("back to the form"), "{text}");
    // Esc does what the line says: the ask is gone and the prompt view stays, with the typed text.
    let fx = press(&mut app, KeyCode::Esc);
    assert!(fx.is_empty(), "{fx:?}");
    assert!(app.composer().help.is_none());
    assert_eq!(app.composer().view, ComposerView::Prompt);
    assert_eq!(app.composer().prompt.text(), "make it faster");
    assert!(screen_text(&app, 80, 24).contains("Tab change settings · Ctrl-S submit · Esc cancel"));
}

#[test]
fn d520bfix_a_press_on_esc_back_to_your_prompt_is_esc() {
    let mut app = panel_up(NewRunLayout::Prompt);
    let text = screen_text(&app, 80, 24);
    let y = text
        .lines()
        .position(|l| l == PROMPT_KEYS)
        .unwrap_or_else(|| panic!("no keys line of the prompt view:\n{text}")) as u16;
    let x = PROMPT_KEYS.split("Esc").next().unwrap().chars().count() as u16 + 1;
    let at = Instant::now();
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        let mouse = MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse_at(mouse, at);
    }
    assert!(app.composer().help.is_none(), "the press is Esc");
    assert_eq!(app.composer().view, ComposerView::Prompt);
}

#[test]
fn d520bfix_the_form_keeps_esc_back_to_the_form() {
    let app = panel_up(NewRunLayout::Form);
    let text = screen_text(&app, 80, 24);
    assert!(text.contains(help_panel::KEYS_WHOLE), "{text}");
    assert!(!text.contains(PROMPT_KEYS), "{text}");
}

fn doc(path: &str) -> String {
    std::fs::read_to_string(format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// The line of `text` that starts with `start`.
fn line_of<'a>(text: &'a str, start: &str) -> &'a str {
    text.lines()
        .find(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("no line starts with {start:?}"))
}

/// The README and the user guide, which the public export keeps; the feature list and the glossary, which it leaves out, are held by the
/// Python test of the docs set (`D520bfixDocsCase`), so this kept file names no file the export leaves out. A test of a document pins
/// facts, not wording: the README's `run.prompt_help` row exists and does not send Esc back to the form, which the prompt view does not do;
/// the user guide's section on prompt help does not either.
#[test]
fn d520bfix_the_docs_do_not_send_esc_back_to_the_form() {
    let readme = doc("README.md");
    let row = line_of(&readme, "| `run.prompt_help` |");
    assert!(
        !row.contains("back to the form"),
        "README run.prompt_help: {row}"
    );
    let guide = doc("docs/user-guide.md");
    let help = section(&guide, "### Prompt help");
    assert!(
        !help.contains("back to the form"),
        "### Prompt help: {help}"
    );
}

/// The user guide's section on New run names the sharing question and the panel of prompt help, and says nowhere that they sit under the
/// Prompt box "as they do on the form": on the form they take the place of the model list (`draw_composer`).
#[test]
fn d520bfix_the_guide_says_where_the_form_shows_the_asks() {
    let guide = doc("docs/user-guide.md");
    let new_run = section(&guide, "### New run");
    assert!(
        new_run.contains("prompt help"),
        "### New run names the panel"
    );
    assert!(
        !new_run.contains("as they do on the form"),
        "### New run: the form shows the asks in place of the model list"
    );
}

/// The text of the section under `heading` (a whole line), up to the next heading of the same or a higher level.
fn section(text: &str, heading: &str) -> String {
    let level = heading.bytes().take_while(|b| *b == b'#').count();
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        let hashes = line.bytes().take_while(|b| *b == b'#').count();
        if inside && hashes > 0 && hashes <= level && line.as_bytes().get(hashes) == Some(&b' ') {
            break;
        }
        if inside {
            out.push_str(line);
            out.push('\n');
        }
        inside |= line == heading;
    }
    assert!(inside, "no heading {heading:?}");
    out
}
