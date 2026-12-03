//! The panel of prompt help: nobody sends a suggestion they could not read.
//!
//! The panel draws the helper's suggestion before the typed text. A suggestion that has more rows than the panel scrolls with the arrow
//! keys, PgUp and PgDn, and a mark on the panel's lower edge says where the window stands and that text is below. `s` sends the
//! suggestion only once its last row has been on the screen; before that the keys line says how to reach the end and `s` starts nothing.
//! A typed text that does not fit beside the suggestion is cut with a mark or left out. Enter sends the typed text at any time.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::help_panel::view;
use ham::tui::{App, DirectSettings, Effect, HelpAnswer, Msg, OwnerLookup, Screen};
use ham_core::backends::{BackendInfo, BackendView, Health};
use ham_core::models::ModelPrefs;
use ham_core::runfilter::{IndexedRead, RunsRead};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::sync::Arc;

const PANEL: &str = "Prompt help: nothing is sent yet";
const ASKING: &str = "Asking the helper for a clearer prompt";
const KEYS_WHOLE: &str = "Enter send yours · s send the suggestion · Esc back to the form";
const KEYS_REACH: &str =
    "↑↓ PgUp PgDn scroll to the end, then s sends it · Enter send yours · Esc back";
const KEYS_SCROLL: &str =
    "Enter send yours · s send the suggestion · ↑↓ PgUp PgDn scroll · Esc back";
const SENDS: &str = "s send the suggestion";
const MORE: &str = "more below";

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn screen_at(app: &App, w: u16, h: u16) -> String {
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

/// The text rows of the panel on a screen, top to bottom, without its frame, and the panel's lower edge.
fn panel_rows(text: &str) -> (Vec<String>, String) {
    let mut rows = Vec::new();
    let mut lines = text.lines().skip_while(|l| !l.contains(PANEL)).skip(1);
    for l in lines.by_ref() {
        if l.starts_with('└') {
            return (rows, l.to_string());
        }
        let inner = l.strip_prefix('│').unwrap_or(l);
        let inner = inner.strip_suffix('│').unwrap_or(inner);
        rows.push(inner.trim_end().to_string());
    }
    panic!("the panel has no lower edge:\n{text}");
}

/// The New run form with `prompt` typed, the target that needs no repository and prompt help on.
fn form(prompt: &str) -> App {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        },
    );
    app.set_prompt_help(true);
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    app.handle_paste(prompt.to_string());
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // no repository
    app
}

/// Ctrl-S on the form: the id of the ask of the helper it made.
fn ask(app: &mut App) -> u64 {
    let fx = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match fx.as_slice() {
        [Effect::PromptHelp { id, .. }] => *id,
        other => panic!("Ctrl-S did not ask the helper: {other:?}"),
    }
}

/// The helper's answer to the ask `id`: a suggestion. It starts nothing.
fn suggest(app: &mut App, id: u64, text: &str) {
    let fx = app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::Suggestion(text.to_string()),
    });
    assert!(fx.is_empty(), "a suggestion starts nothing: {fx:?}");
}

/// The prompt of the start among `effects`, when one went out.
fn sent(effects: &[Effect]) -> Option<String> {
    effects.iter().find_map(|e| match e {
        Effect::SubmitDirect { args, .. } | Effect::SubmitDirectOn { args, .. } => {
            Some(args.prompt.clone())
        }
        _ => None,
    })
}

/// The longest text `tag1 tag2 ...` of at most `n` characters, and its last word.
fn words(tag: &str, n: usize) -> (String, String) {
    let mut text = String::new();
    let mut i = 0;
    loop {
        let next = format!("{tag}{}", i + 1);
        let more = next.len() + usize::from(!text.is_empty());
        if text.len() + more > n {
            break;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&next);
        i += 1;
    }
    (text, format!("{tag}{i}"))
}

/// The form at 80x24 with the typed text and the helper's suggestion of the two lengths, the panel drawn once.
fn panel_80x24(typed_n: usize, sug_n: usize) -> (App, String, String, String) {
    let (typed, _) = words("mine", typed_n);
    let (sug, last) = words("word", sug_n);
    let mut app = form(&typed);
    let id = ask(&mut app);
    let asking = screen_at(&app, 80, 24);
    assert!(asking.contains(ASKING), "{asking}");
    suggest(&mut app, id, &sug);
    (app, typed, sug, last)
}

#[test]
fn b668_s_sends_nothing_before_the_suggestions_end_was_on_screen_and_all_of_it_after() {
    let mut wrong = Vec::new();
    for (typed_n, sug_n) in [(300usize, 600usize), (900, 1_500), (2_000, 3_900)] {
        let (mut app, typed, sug, last) = panel_80x24(typed_n, sug_n);
        let pair = format!(
            "typed {} + suggested {} characters at 80x24",
            typed.chars().count(),
            sug.chars().count()
        );
        let mut text = screen_at(&app, 80, 24);
        assert!(text.contains(PANEL), "{pair}:\n{text}");
        let mut pages = 0;
        let mut early = None;
        while !text.contains(&last) && pages < 80 {
            // The end of the suggestion was never on the screen: `s` starts nothing and the panel stays.
            let fx = press(&mut app, KeyCode::Char('s'));
            if let Some(prompt) = sent(&fx) {
                early = Some(prompt);
                break;
            }
            assert!(fx.is_empty(), "{pair}: {fx:?}");
            // The keys line says how to reach the end and does not offer `s`; the lower edge says that text is below.
            for part in [KEYS_REACH, MORE] {
                if !text.contains(part) {
                    wrong.push(format!(
                        "{pair}: after {pages} pages the screen lacks {part:?}"
                    ));
                }
            }
            if text.contains(SENDS) {
                wrong.push(format!(
                    "{pair}: after {pages} pages the keys line offers s"
                ));
            }
            press(&mut app, KeyCode::PageDown);
            pages += 1;
            text = screen_at(&app, 80, 24);
        }
        if let Some(prompt) = early {
            wrong.push(format!(
                "{pair}: s started a run with {} characters of the helper's text after {pages} pages; its last word {last} was never on the screen",
                prompt.chars().count()
            ));
            println!("the screen of {pair} when s sent:\n{text}");
            continue;
        }
        if !text.contains(&last) {
            wrong.push(format!(
                "{pair}: the last word {last} was not reached with {pages} presses of PgDn"
            ));
            println!("the screen of {pair} after {pages} pages:\n{text}");
            continue;
        }
        if sug_n >= 1_500 && pages == 0 {
            wrong.push(format!(
                "{pair}: the pair does not make the suggestion scroll"
            ));
        }
        // The last row is on the screen: the keys line offers `s`, nothing is below, and `s` sends the whole suggestion.
        let keys = if pages == 0 { KEYS_WHOLE } else { KEYS_SCROLL };
        if !text.contains(keys) || text.contains(MORE) {
            wrong.push(format!(
                "{pair}: at the end the screen lacks {keys:?} or still says {MORE:?}"
            ));
            println!("the screen of {pair} at the end:\n{text}");
        }
        let fx = press(&mut app, KeyCode::Char('s'));
        match sent(&fx) {
            Some(prompt) if prompt == sug => {}
            other => wrong.push(format!(
                "{pair}: s after the end was shown sent {:?}",
                other.map(|p| p.chars().count())
            )),
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn b668_the_suggestion_stands_first_and_a_typed_text_without_room_is_cut_or_left_out() {
    // The suggestion fits and the typed text does not: the suggestion whole, then the typed text cut, its last row ending in a mark.
    let (mut app, typed, sug, last) = panel_80x24(900, 300);
    let text = screen_at(&app, 80, 24);
    let (rows, edge) = panel_rows(&text);
    assert!(rows[0].starts_with("Suggested  word1 "), "{text}");
    let end = rows.iter().position(|r| r.contains(&last)).unwrap();
    let mine = rows
        .iter()
        .position(|r| r.starts_with("Yours      mine1 "))
        .unwrap_or_else(|| panic!("the typed text is not in the panel:\n{text}"));
    assert!(
        end < mine,
        "the suggestion stands before the typed text:\n{text}"
    );
    let typed_last = typed.rsplit(' ').next().unwrap();
    assert!(
        !rows.iter().any(|r| r.contains(typed_last)),
        "the typed text does not fit:\n{text}"
    );
    let cut = rows.iter().rev().find(|r| !r.is_empty()).unwrap();
    assert!(
        cut.ends_with('…') && cut.contains("mine"),
        "the cut typed text ends in a mark:\n{text}"
    );
    assert!(
        text.contains(KEYS_WHOLE) && !edge.contains("lines"),
        "{text}"
    );
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(
        sent(&fx).as_deref(),
        Some(sug.as_str()),
        "the whole suggestion was shown"
    );

    // The suggestion has more rows than the panel: the typed text is left out.
    let (app, _, _, _) = panel_80x24(300, 1_500);
    let text = screen_at(&app, 80, 24);
    let (rows, edge) = panel_rows(&text);
    assert!(rows[0].starts_with("Suggested  word1 "), "{text}");
    assert!(!rows.iter().any(|r| r.contains("Yours")), "{text}");
    assert!(
        rows.iter().all(|r| !r.is_empty()),
        "every row is used:\n{text}"
    );
    assert!(edge.contains("lines 1-") && edge.contains(MORE), "{text}");

    // Both fit: the suggestion, then the typed text, both whole and no mark.
    let (typed, typed_last) = words("mine", 300);
    let (sug, last) = words("word", 600);
    let mut app = form(&typed);
    let id = ask(&mut app);
    suggest(&mut app, id, &sug);
    let text = screen_at(&app, 140, 50);
    let (rows, edge) = panel_rows(&text);
    assert!(rows[0].starts_with("Suggested  word1 "), "{text}");
    let end = rows.iter().position(|r| r.contains(&last)).unwrap();
    let mine = rows
        .iter()
        .position(|r| r.starts_with("Yours      mine1 "))
        .unwrap();
    assert!(end < mine, "{text}");
    assert!(rows.iter().any(|r| r.contains(&typed_last)), "{text}");
    assert!(!rows.iter().any(|r| r.ends_with('…')), "{text}");
    assert!(
        text.contains(KEYS_WHOLE) && !edge.contains("lines"),
        "{text}"
    );
}

#[test]
fn b668_the_arrow_keys_move_a_row_the_page_keys_a_page_and_both_stop_at_the_ends() {
    let (mut app, typed, _, last) = panel_80x24(900, 1_500);
    let text = screen_at(&app, 80, 24);
    println!(
        "the panel at 80x24, a typed text of 900 and a suggestion of 1,500 characters:\n{text}"
    );
    let (top, edge) = panel_rows(&text);
    assert!(top[0].starts_with("Suggested  word1 "), "{text}");
    let n = top.len();
    assert!(n >= 5, "the panel has rows to scroll in at 80x24:\n{text}");
    assert!(edge.contains(&format!("lines 1-{n} of ")), "{edge}");
    assert!(edge.contains(MORE), "{edge}");
    let rows_at = |app: &App| panel_rows(&screen_at(app, 80, 24));

    // Up at the start changes nothing; Down moves one row; Up moves it back.
    press(&mut app, KeyCode::Up);
    assert_eq!(rows_at(&app).0, top);
    press(&mut app, KeyCode::Down);
    let (down, edge) = rows_at(&app);
    assert_eq!(down[..n - 1], top[1..]);
    assert!(edge.contains(&format!("lines 2-{} of ", n + 1)), "{edge}");
    press(&mut app, KeyCode::Up);
    assert_eq!(rows_at(&app).0, top);

    // PgDn moves a page, which keeps one row of the page before; PgUp moves it back.
    press(&mut app, KeyCode::PageDown);
    let (page, _) = rows_at(&app);
    assert_eq!(page[0], top[n - 1]);
    press(&mut app, KeyCode::PageUp);
    assert_eq!(rows_at(&app).0, top);

    // Far more presses of PgDn than the suggestion has pages: the window stops at the end and the mark says nothing is below.
    for _ in 0..80 {
        press(&mut app, KeyCode::PageDown);
    }
    let (end, edge) = rows_at(&app);
    println!("the same panel at its end:\n{}", screen_at(&app, 80, 24));
    assert!(end[n - 1].ends_with(&last), "{end:?}");
    assert!(edge.contains("lines ") && !edge.contains(MORE), "{edge}");
    press(&mut app, KeyCode::Down);
    assert_eq!(rows_at(&app).0, end, "Down at the end changes nothing");
    // One page up from the end, not eighty: the first row of the end is the last row now.
    press(&mut app, KeyCode::PageUp);
    let (up, edge) = rows_at(&app);
    assert_eq!(up[n - 1], end[0]);
    assert!(edge.contains(MORE), "{edge}");

    // Every other key leaves the panel as it is, and Enter still sends the typed text.
    for c in [KeyCode::Char('x'), KeyCode::Home, KeyCode::Tab] {
        assert!(press(&mut app, c).is_empty());
    }
    assert_eq!(rows_at(&app).0, up);
    let fx = press(&mut app, KeyCode::Enter);
    assert_eq!(sent(&fx).as_deref(), Some(typed.as_str()));
}

#[test]
fn b668_a_suggestion_that_fits_whole_takes_s_at_once() {
    // The panel was drawn with the whole suggestion.
    let (mut app, _, sug, last) = panel_80x24(40, 200);
    let text = screen_at(&app, 80, 24);
    assert!(text.contains(&last) && text.contains(KEYS_WHOLE), "{text}");
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()));

    // The answer came while the form was on the screen with room for the whole suggestion: `s` is taken before the next frame is asked for.
    let (mut app, _, sug, _) = panel_80x24(40, 200);
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()));
}

#[test]
fn b668_s_sends_nothing_while_no_frame_could_show_the_end_of_the_suggestion() {
    // The form was never drawn: nothing was on a screen, so `s` starts nothing until a frame showed the suggestion whole.
    let (typed, _) = words("mine", 40);
    let (sug, last) = words("word", 200);
    let mut app = form(&typed);
    let id = ask(&mut app);
    suggest(&mut app, id, &sug);
    let fx = press(&mut app, KeyCode::Char('s'));
    assert!(
        fx.is_empty(),
        "s before any frame sent {:?}",
        sent(&fx).map(|p| p.len())
    );
    let text = screen_at(&app, 80, 24);
    assert!(text.contains(PANEL) && text.contains(&last), "{text}");
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()));

    // The answer came while a large window had room for the whole suggestion, and the next frame is of a small window that has not:
    // `s` starts nothing until the end was reached in the small window.
    let (typed, _) = words("mine", 300);
    let (sug, last) = words("word", 900);
    let mut app = form(&typed);
    let id = ask(&mut app);
    let asking = screen_at(&app, 140, 50);
    assert!(asking.contains(ASKING), "{asking}");
    suggest(&mut app, id, &sug);
    let mut text = screen_at(&app, 80, 24);
    assert!(
        text.contains(PANEL) && !text.contains(&last) && text.contains(KEYS_REACH),
        "{text}"
    );
    let fx = press(&mut app, KeyCode::Char('s'));
    assert!(
        fx.is_empty(),
        "s sent {:?} though the small window never showed the end",
        sent(&fx).map(|p| p.len())
    );
    for _ in 0..20 {
        if text.contains(&last) {
            break;
        }
        press(&mut app, KeyCode::PageDown);
        text = screen_at(&app, 80, 24);
    }
    assert!(text.contains(&last) && text.contains(KEYS_SCROLL), "{text}");
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()));
}

#[test]
fn b668_once_the_end_was_on_screen_s_sends_from_any_place_of_the_suggestion() {
    let (mut app, _, sug, last) = panel_80x24(300, 1_500);
    let mut text = screen_at(&app, 80, 24);
    for _ in 0..20 {
        if text.contains(&last) {
            break;
        }
        press(&mut app, KeyCode::PageDown);
        text = screen_at(&app, 80, 24);
    }
    assert!(text.contains(&last), "{text}");
    // Back to the start: the end is not on the screen now, and it has been.
    for _ in 0..20 {
        press(&mut app, KeyCode::PageUp);
    }
    let text = screen_at(&app, 80, 24);
    let (rows, edge) = panel_rows(&text);
    assert!(rows[0].starts_with("Suggested  word1 "), "{text}");
    assert!(
        !text.contains(&last) && edge.contains(MORE) && text.contains(KEYS_SCROLL),
        "{text}"
    );
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()));
}

#[test]
fn b668_the_panel_keeps_the_line_breaks_of_a_suggestion_and_shows_nothing_without_room() {
    // The suggestion's own line breaks stay line breaks, and the typed text follows it.
    let v = view(
        "Fix the test.\n\nKeep what it checks.\n",
        "fix it",
        40,
        9,
        0,
    );
    assert_eq!(
        v.lines,
        [
            "Suggested  Fix the test.",
            "",
            "Keep what it checks.",
            "Yours      fix it"
        ]
    );
    assert!(v.end_shown() && !v.scrolls() && v.place().is_none());

    // No column or no row: nothing is shown, so the end of the suggestion is not shown either.
    for (width, rows) in [(0, 9), (40, 0)] {
        let v = view("Fix the test.", "fix it", width, rows, 0);
        assert!(v.lines.is_empty() && !v.end_shown(), "{width}x{rows}");
    }

    // A window onto a longer suggestion starts at its first row, moves a row or a page and never leaves the suggestion.
    let long = (1..=30)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let v = view(&long, "fix it", 40, 9, 0);
    assert_eq!(v.lines[0], "Suggested  line 1");
    assert_eq!(v.lines.len(), 9);
    assert!(!v.end_shown() && v.scrolls());
    assert_eq!(v.place().as_deref(), Some("lines 1-9 of 30 · more below"));
    assert_eq!(
        (v.moved(-1), v.moved(1), v.moved(100), v.page()),
        (0, 1, 21, 8)
    );
    let v = view(&long, "fix it", 40, 9, 500);
    assert_eq!((v.first, v.shown, v.total, v.max_first), (21, 9, 30, 21));
    assert!(v.end_shown());
    assert_eq!(v.lines.last().map(String::as_str), Some("line 30"));
    assert_eq!(v.place().as_deref(), Some("lines 22-30 of 30"));

    // A typed text that is cut ends in the mark inside the panel's width.
    let v = view("ok", "one two three four five six seven", 12, 3, 0);
    assert_eq!(v.lines.len(), 3, "{:?}", v.lines);
    assert!(v.lines[2].ends_with('…'), "{:?}", v.lines);
    assert!(
        v.lines
            .iter()
            .all(|l| ratatui::text::Span::raw(l.as_str()).width() <= 12),
        "{:?}",
        v.lines
    );
    assert!(v.end_shown());
}

#[test]
fn b668_a_short_window_never_lets_s_send_what_it_did_not_show() {
    // Windows that leave the panel few rows or none: `s` sends nothing before the last row of the suggestion was on the screen. Where the
    // panel has a row, the end is reached with the arrow key and `s` then sends; where it has none, Enter alone sends.
    let mut said = Vec::new();
    for h in 8u16..=19 {
        let (typed, _) = words("mine", 300);
        let (sug, last) = words("word", 600);
        let mut app = form(&typed);
        let id = ask(&mut app);
        screen_at(&app, 80, h);
        suggest(&mut app, id, &sug);
        let mut text = screen_at(&app, 80, h);
        let mut downs = 0;
        while !text.contains(&last) && downs < 120 {
            let fx = press(&mut app, KeyCode::Char('s'));
            assert!(
                fx.is_empty(),
                "80x{h}: s sent {:?} characters though the end was never on the screen:\n{text}",
                sent(&fx).map(|p| p.len())
            );
            press(&mut app, KeyCode::Down);
            downs += 1;
            text = screen_at(&app, 80, h);
        }
        if text.contains(&last) {
            said.push(format!("80x{h}: the end after {downs} rows"));
            let fx = press(&mut app, KeyCode::Char('s'));
            assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()), "80x{h}");
        } else {
            said.push(format!("80x{h}: no row of the suggestion"));
            assert!(
                !text.contains("word"),
                "80x{h}: the panel shows rows of the suggestion and its end cannot be reached:\n{text}"
            );
            let fx = press(&mut app, KeyCode::Char('s'));
            assert!(fx.is_empty(), "80x{h}: {fx:?}");
            let fx = press(&mut app, KeyCode::Enter);
            assert_eq!(sent(&fx).as_deref(), Some(typed.as_str()), "80x{h}");
        }
    }
    println!("{}", said.join("\n"));
    // The test meets both kinds of window.
    assert!(said.iter().any(|s| s.ends_with("rows")), "{said:?}");
}

#[test]
fn b668_the_panel_scrolls_to_its_end_beside_the_backend_box() {
    // A client with two backends has one more box on the form, so the panel has three rows fewer: the end is still reached, and only
    // then does `s` send.
    let (typed, _) = words("mine", 300);
    let (sug, last) = words("word", 1_500);
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        },
    );
    app.set_prompt_help(true);
    app.set_backends(OwnerLookup(Arc::new(|_| Some("work".to_string()))), None);
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(Vec::new()),
        index: Vec::new(),
    })));
    let backend = |alias: &str| BackendInfo {
        alias: alias.into(),
        health: Health::Up,
        version: Some("5.05".into()),
        stale: false,
        customer_content: true,
        profile: Some(alias.into()),
    };
    app.update(Msg::Backends(Some(BackendView {
        backends: vec![backend("work"), backend("lab")],
    })));
    press(&mut app, KeyCode::Char('n'));
    app.handle_paste(typed);
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // no repository
    for _ in 0..4 {
        press(&mut app, KeyCode::Tab); // Repository, Base ref, Options, Backend
    }
    press(&mut app, KeyCode::Right);
    let id = ask(&mut app);
    let asking = screen_at(&app, 80, 24);
    assert!(
        asking.contains(ASKING) && asking.contains("Backend"),
        "{asking}"
    );
    suggest(&mut app, id, &sug);
    let mut text = screen_at(&app, 80, 24);
    let (rows, edge) = panel_rows(&text);
    assert_eq!(
        rows.len(),
        6,
        "nine rows less the three of the Backend box:\n{text}"
    );
    assert!(
        edge.contains("lines 1-6 of ") && edge.contains(MORE),
        "{text}"
    );
    let mut pages = 0;
    while !text.contains(&last) && pages < 40 {
        assert!(press(&mut app, KeyCode::Char('s')).is_empty(), "{text}");
        press(&mut app, KeyCode::PageDown);
        pages += 1;
        text = screen_at(&app, 80, 24);
    }
    assert!(pages > 0 && text.contains(&last), "{text}");
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()));
}

/// The first and the last line of the suggestion that the panel's lower edge names (`lines a-b of n`), and `n`.
fn edge_lines(edge: &str) -> (usize, usize, usize) {
    let at = edge
        .find("lines ")
        .unwrap_or_else(|| panic!("the lower edge names no lines: {edge}"));
    let mut numbers = edge[at..]
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<usize>().unwrap());
    (
        numbers.next().unwrap(),
        numbers.next().unwrap(),
        numbers.next().unwrap(),
    )
}

#[test]
fn b668_the_rows_read_off_the_screen_while_the_panel_scrolls_are_the_whole_suggestion() {
    // A suggestion whose rows fill the width of the panel: a run of letters and digits with no blank in it is broken at the width, and
    // words follow it. The rows are read off an 80x24 screen, window after window, until the lower edge names the last line. Put
    // together they are the suggestion, blanks aside: every column of a full row was drawn. Rows made for the whole width of the box,
    // with the two columns of its frame not taken off, lose their last two characters on the screen, and `s` would send a text that
    // was never shown whole.
    let run: String = (0..260).map(|i| format!("r{i:04}")).collect();
    let (tail, last) = words("word", 400);
    let sug = format!("{run} {tail}");
    let (typed, _) = words("mine", 40);
    let mut app = form(&typed);
    let id = ask(&mut app);
    let asking = screen_at(&app, 80, 24);
    assert!(asking.contains(ASKING), "{asking}");
    suggest(&mut app, id, &sug);
    let mut read: Vec<Option<String>> = Vec::new();
    let mut frames = 0;
    loop {
        let text = screen_at(&app, 80, 24);
        let (rows, edge) = panel_rows(&text);
        let (from, to, total) = edge_lines(&edge);
        assert_eq!(
            to + 1 - from,
            rows.len(),
            "the lower edge names the rows on the screen:\n{text}"
        );
        read.resize(total, None);
        for (i, row) in rows.iter().enumerate() {
            let at = from - 1 + i;
            if let Some(before) = &read[at] {
                assert_eq!(
                    before,
                    row,
                    "line {} reads differently in two windows",
                    at + 1
                );
            }
            read[at] = Some(row.clone());
        }
        if !edge.contains(MORE) {
            assert_eq!(to, total, "{text}");
            break;
        }
        frames += 1;
        assert!(frames < 60, "the end was not reached:\n{text}");
        press(&mut app, KeyCode::PageDown);
    }
    assert!(
        frames > 0,
        "the suggestion fits the panel: the test needs one that scrolls"
    );
    assert!(
        read.iter().all(Option::is_some),
        "a line of the suggestion was never on the screen: {read:?}"
    );
    let rows: Vec<String> = read.into_iter().flatten().collect();
    // TRIGGER PRESENT: rows of this suggestion fill the 78 columns inside the frame of an 80-column screen.
    let full = rows.iter().filter(|row| row.chars().count() == 78).count();
    assert!(
        full >= 10,
        "{full} rows of the suggestion fill the width: {rows:?}"
    );
    let no_blanks =
        |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
    assert_eq!(
        no_blanks(&rows.concat()),
        no_blanks(&format!("Suggested {sug}")),
        "the rows read off the screen are not the suggestion"
    );
    assert!(rows.concat().ends_with(&last));
    // The whole text was on the screen: `s` sends it.
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(sug.as_str()));
}

const KEYS_TALLER: &str =
    "Make the window taller to read the suggestion · Enter send yours · Esc back";

#[test]
fn b668_a_window_with_no_row_for_the_suggestion_says_to_make_it_taller_and_offers_no_s() {
    // 80x14 leaves the panel no row: nothing of the suggestion is on the screen, and no key brings it there. Until the end of the
    // suggestion was on a screen the keys line says to make the window taller and offers no `s`; `s` starts nothing, and Enter sends
    // the typed text.
    let (typed, _) = words("mine", 300);
    let (sug, _) = words("word", 1_500);
    let mut app = form(&typed);
    let id = ask(&mut app);
    screen_at(&app, 80, 14);
    suggest(&mut app, id, &sug);
    let small = screen_at(&app, 80, 14);
    // TRIGGER PRESENT: the panel is up and shows no row of the suggestion.
    assert!(small.contains(PANEL) && !small.contains("word"), "{small}");
    assert!(small.contains(KEYS_TALLER), "{small}");
    assert!(
        !small.contains(SENDS) && !small.contains("s sends"),
        "the keys line offers s for a text that is not on the screen:\n{small}"
    );
    assert_eq!(ham::tui::help_panel::KEYS_TALLER, KEYS_TALLER);
    let fx = press(&mut app, KeyCode::Char('s'));
    assert!(fx.is_empty(), "s sent {:?}", sent(&fx).map(|p| p.len()));
    // A taller window shows rows of the suggestion: the line names the way to its end.
    let tall = screen_at(&app, 80, 24);
    assert!(
        tall.contains("word1 ") && tall.contains(KEYS_REACH) && !tall.contains(KEYS_TALLER),
        "{tall}"
    );
    // The small window again, the end still unseen: the line asks for a taller window, and Enter sends the typed text.
    let small = screen_at(&app, 80, 14);
    assert!(
        small.contains(KEYS_TALLER) && !small.contains(SENDS),
        "{small}"
    );
    let fx = press(&mut app, KeyCode::Enter);
    assert_eq!(sent(&fx).as_deref(), Some(typed.as_str()));

    // Kept as built: once the whole suggestion was on a screen, a smaller window still lets `s` through, and its keys line still
    // offers it.
    let (short, _) = words("word", 60);
    let mut app = form(&typed);
    let id = ask(&mut app);
    screen_at(&app, 80, 24);
    suggest(&mut app, id, &short);
    let whole = screen_at(&app, 80, 24);
    assert!(
        whole.contains(&short) && whole.contains(KEYS_WHOLE),
        "{whole}"
    );
    let small = screen_at(&app, 80, 14);
    assert!(
        small.contains(PANEL)
            && !small.contains("word")
            && small.contains(SENDS)
            && !small.contains(KEYS_TALLER),
        "{small}"
    );
    let fx = press(&mut app, KeyCode::Char('s'));
    assert_eq!(sent(&fx).as_deref(), Some(short.as_str()));
}
