//! Issue 454: the keyboard enhancement flags of the terminal session. Where the terminal reports support for them, the session pushes flag 1
//! (disambiguate escape codes, `ESC [ > 1 u`) right after it enters the alternate screen and pops it (`ESC [ < 1 u`) right before it leaves,
//! so both act on the alternate screen's own stack; a terminal without support, a question that got no answer and the setting
//! `ui.keyboard_enhancement = false` get no push and no pop, and with the setting off the terminal is not asked at all.
#![allow(clippy::unwrap_used)]

use ham::tui::session::{Modes, ask_keyboard, write_enter, write_restore, write_start};
use std::cell::Cell;
use std::io;

const PUSH: &str = "\x1b[>1u";
const POP: &str = "\x1b[<1u";

fn enter(m: &Modes) -> String {
    let mut out = Vec::new();
    write_enter(&mut out, m).unwrap();
    String::from_utf8(out).unwrap()
}

fn restore(m: &Modes) -> String {
    let mut out = Vec::new();
    write_restore(&mut out, m).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn i454_with_support_the_push_follows_the_alternate_screen_and_the_pop_comes_before_leaving_it() {
    let m = Modes::tui(false).with_keyboard(true);
    assert_eq!(
        enter(&m),
        "\x1b[?1049h\x1b[>1u\x1b[?2004h\x1b[?1004h",
        "the push is written on the alternate screen, before the other modes"
    );
    assert_eq!(
        restore(&m),
        "\x1b[?1004l\x1b[?2004l\x1b[<1u\x1b[?1049l\x1b[0m\x1b[?25h",
        "the pop is written on the alternate screen, right before it is left"
    );
    // With the mouse too: one push at the start, one pop at the end, in that order around the alternate screen.
    let m = Modes::tui(true).with_keyboard(true);
    let mut whole = Vec::new();
    write_start(&mut whole, &m).unwrap();
    write_restore(&mut whole, &m).unwrap();
    let text = String::from_utf8(whole).unwrap();
    assert_eq!(text.matches(PUSH).count(), 1, "{text:?}");
    assert_eq!(text.matches(POP).count(), 1, "{text:?}");
    let alt_on = text.find("\x1b[?1049h").unwrap();
    let alt_off = text.rfind("\x1b[?1049l").unwrap();
    let (push, pop) = (text.find(PUSH).unwrap(), text.find(POP).unwrap());
    assert!(alt_on < push && push < pop && pop < alt_off, "{text:?}");
}

#[test]
fn i454_without_the_flag_no_push_and_no_pop_are_written() {
    for mouse in [false, true] {
        let m = Modes::tui(mouse);
        assert!(
            !m.keyboard,
            "the TUI's modes leave the flag off until the session asks"
        );
        let mut whole = Vec::new();
        write_start(&mut whole, &m).unwrap();
        write_restore(&mut whole, &m).unwrap();
        let text = String::from_utf8(whole).unwrap();
        assert!(!text.contains(PUSH) && !text.contains(POP), "{text:?}");
        assert!(
            !text.contains("\x1b[>") && !text.contains("\x1b[<"),
            "{text:?}"
        );
    }
}

#[test]
fn i454_a_terminal_that_reports_support_is_asked_once_and_gets_the_push() {
    let asked = Cell::new(0);
    let on = ask_keyboard(true, || {
        asked.set(asked.get() + 1);
        Ok(true)
    });
    assert!(on, "a terminal that reports support gets the flag");
    assert_eq!(asked.get(), 1, "the terminal is asked once");
}

#[test]
fn i454_no_support_or_no_answer_means_no_push() {
    let asked = Cell::new(0);
    assert!(!ask_keyboard(true, || {
        asked.set(asked.get() + 1);
        Ok(false)
    }));
    assert!(!ask_keyboard(true, || {
        asked.set(asked.get() + 1);
        Err(io::Error::other(
            "The keyboard enhancement status could not be read within a normal duration",
        ))
    }));
    assert_eq!(asked.get(), 2, "the terminal was asked each time");
}

#[test]
fn i454_with_the_setting_off_the_terminal_is_not_asked() {
    let asked = Cell::new(false);
    let on = ask_keyboard(false, || {
        asked.set(true);
        Ok(true)
    });
    assert!(!on, "the setting off: no push");
    assert!(!asked.get(), "the setting off: no question");
}
