//! Review of issue 1331: the New run form takes its prompt as text and has no standard input or form for a file. A typed prompt of a lone dash,
//! which a command line reads as standard input with `--prompt -`, is refused with the parser's sentence that names both ways of reading a
//! prompt, and `--prompt-file <path>` or `--prompt -` typed in the Options box is refused with the sentence the message box uses for them.
//! Nothing is submitted in either case.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::{App, DirectSettings, Effect, Screen};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const LONE_DASH: &str = "a prompt of a lone - is not sent as text: --prompt - reads the prompt from standard input and --prompt-file <path> reads it from a file";

/// The sentence of the message box for both prompt sources (`ham_core::command::PROMPT_SOURCE_IN_A_SHELL`), word for word.
const IN_A_SHELL: &str = "--prompt-file and --prompt - run from a shell: the message box has no standard input and opens no form for a file; start the run from a shell with ham --prompt-file <path> <target> --direct, or cat <path> | ham --prompt - <target> --direct";

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        press(app, KeyCode::Char(ch));
    }
}

/// The screen as text with its blanks squeezed, so a sentence that wraps reads as one line.
fn screen(app: &App) -> String {
    let (w, h) = (400u16, 40u16);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push(' ');
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The form with `prompt` typed, the target `--s3-only` and `options` typed in the Options box.
fn form(prompt: &str, options: &str) -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    type_text(&mut app, prompt);
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // --s3-only
    press(&mut app, KeyCode::Tab); // Repository
    press(&mut app, KeyCode::Tab); // Base ref
    press(&mut app, KeyCode::Tab); // Options
    type_text(&mut app, options);
    app
}

fn submit(app: &mut App) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

#[test]
fn d1331fix_the_form_refuses_a_typed_prompt_of_a_lone_dash_with_the_sentence() {
    let mut app = form("-", "");
    let effects = submit(&mut app);
    assert!(effects.is_empty(), "a lone dash was submitted: {effects:?}");
    let text = screen(&app);
    assert!(text.contains(&format!("error: {LONE_DASH}")), "{text}");
}

#[test]
fn d1331fix_the_options_box_refuses_both_prompt_sources_with_the_message_box_sentence() {
    for options in [
        "--prompt-file brief.md",
        "--prompt -",
        "--goal off --prompt-file brief.md",
    ] {
        let mut app = form("build x", options);
        let effects = submit(&mut app);
        assert!(effects.is_empty(), "{options:?} started a run: {effects:?}");
        let text = screen(&app);
        assert!(
            text.contains(&format!("error: {IN_A_SHELL}")),
            "{options:?}: {text}"
        );
    }
}
