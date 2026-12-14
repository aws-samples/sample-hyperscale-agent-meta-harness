//! Issue 1331 review: the New run screen sends the prompt the person typed, as `--prompt <typed text>`, and `--prompt -` on a command line
//! reads standard input. A typed prompt of a lone dash has no text form that parses back to it, so the form refuses it with the parser's
//! sentence (`ham_core::command::LONE_DASH_PROMPT`, the lead's ruling on the review) and submits nothing; it never reads standard input that
//! the terminal app has none of.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::{App, DirectSettings, Effect, Screen};

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

#[test]
fn i1331_a_typed_prompt_of_a_lone_dash_is_never_submitted_as_standard_input() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    press(&mut app, KeyCode::Char('-'));
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // --s3-only
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::SubmitDirect { args, .. } if args.prompt_from.is_some())),
        "{effects:?}"
    );
    assert!(effects.is_empty(), "{effects:?}");
}
