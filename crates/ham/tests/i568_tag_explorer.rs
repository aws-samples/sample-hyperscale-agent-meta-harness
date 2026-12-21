//! The held runs are 1:{a,b,x,y}, 2:{a,x}, 3:{b,c,d}, 4:{a,b,c} and 5:{} (no tags), run 1 the newest, each tag a `topic:` tag.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::tagsfx;

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ham::tui::{App, Effect, Screen, TagsOrigin};
use std::time::{Duration, Instant};
use tagsfx::*;

fn t(v: &str) -> String {
    format!("topic:{v}")
}

/// The five runs on the Runs screen, every page read.
fn five() -> (App, Vec<String>) {
    let tags: [&[&str]; 5] = [
        &["topic:a", "topic:b", "topic:x", "topic:y"],
        &["topic:a", "topic:x"],
        &["topic:b", "topic:c", "topic:d"],
        &["topic:a", "topic:b", "topic:c"],
        &[],
    ];
    let ids: Vec<String> = (1..=5).map(id).collect();
    let runs = ids
        .iter()
        .enumerate()
        .map(|(n, run)| s3_only(run, &format!("2026-10-20T{:02}:00:00Z", 11 - n)))
        .collect();
    let index = ids
        .iter()
        .zip(tags)
        .map(|(run, tags)| entry(run, Some(tags)))
        .collect();
    (app_with(runs, index), ids)
}

/// One drawn tag row: the mark (`+`, `-` or a blank), the tag, RUNS, and whether the cursor is on it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Marked {
    mark: char,
    tag: String,
    runs: usize,
    cursor: bool,
}

fn marked(text: &str) -> Vec<Marked> {
    let drawn = rows(text);
    let marks: Vec<char> = text
        .lines()
        .filter_map(|l| {
            let inner: Vec<char> = l.strip_prefix('\u{2502}')?.chars().collect();
            let body: String = inner.get(3..)?.iter().collect();
            let mut words = body.split_whitespace();
            let tag = words.next()?;
            words.next()?.parse::<usize>().ok()?;
            tag.contains(':').then_some(inner[1])
        })
        .collect();
    assert_eq!(drawn.len(), marks.len(), "{text}");
    drawn
        .into_iter()
        .zip(marks)
        .map(|(r, mark)| Marked {
            mark,
            tag: r.tag,
            runs: r.runs,
            cursor: r.cursor,
        })
        .collect()
}

/// The rows as `<mark><tag> <runs>` with the short names: `+b 1`, `-a 2`, ` c 1`.
fn short(text: &str) -> Vec<String> {
    marked(text)
        .iter()
        .map(|m| {
            format!(
                "{}{} {}",
                m.mark,
                m.tag.trim_start_matches("topic:"),
                m.runs
            )
        })
        .collect()
}

fn cursor_short(text: &str) -> Option<String> {
    cursor_tag(text).map(|t| t.trim_start_matches("topic:").to_string())
}

fn note(app: &App) -> String {
    bottom_two(&screen(app)).0
}

fn help_at(app: &App, w: u16) -> String {
    bottom_two(&screen_text(app, w, 30)).1
}

fn want(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

fn mouse(app: &mut App, kind: MouseEventKind, x: u16, y: u16, at: Instant) -> Vec<Effect> {
    app.handle_mouse_at(
        MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
        at,
    )
}

fn click(app: &mut App, x: u16, y: u16, at: Instant) -> Vec<Effect> {
    let mut effects = mouse(app, MouseEventKind::Down(MouseButton::Left), x, y, at);
    effects.extend(mouse(app, MouseEventKind::Up(MouseButton::Left), x, y, at));
    effects
}

/// The column and row where `needle` starts.
fn pos_of(text: &str, needle: &str) -> (u16, u16) {
    for (y, line) in text.lines().enumerate() {
        if let Some(at) = line.find(needle) {
            return (line[..at].chars().count() as u16, y as u16);
        }
    }
    panic!("{needle:?} is not on the screen:\n{text}");
}

#[test]
fn i568_space_x_and_click_marks() {
    let (mut app, ids) = five();
    ch(&mut app, 't');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&[" a 3", " b 3", " x 2", " c 2", " y 1", " d 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("a"));
    // `x` excludes the cursor's tag: it is marked `-` and counts the runs it takes out; the others count the runs left (3 and 5).
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["-a 3", " b 1", " c 1", " d 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("a"));
    assert_eq!(note(&app), "2 of 5 runs match -topic:a \u{b7} 4 tags");
    // Space picks b: the picked rows come first, the excluded rows second, and the cursor follows its tag to the top.
    ch(&mut app, 'j');
    ch(&mut app, ' ');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+b 1", "-a 2", " c 1", " d 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("b"));
    assert_eq!(
        note(&app),
        "1 of 5 runs match +topic:b -topic:a \u{b7} 4 tags"
    );
    // Space on a `-` row picks the tag and drops its exclusion.
    ch(&mut app, 'j');
    ch(&mut app, ' ');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+a 2", "+b 2", " x 1", " y 1", " c 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("a"));
    assert_eq!(
        note(&app),
        "2 of 5 runs match +topic:b +topic:a \u{b7} 5 tags"
    );
    // `x` on a `+` row excludes the tag and drops its pick; `x` again on the `-` row clears the exclusion.
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+b 1", "-a 2", " c 1", " d 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("a"));
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+b 3", " a 2", " c 2", " x 1", " y 1", " d 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("a"));
    // A press on a row moves the cursor (as today); `x` there excludes that tag.
    let (x, y) = pos_of(&text, "topic:d");
    let t0 = Instant::now();
    assert!(click(&mut app, x + 2, y, t0).is_empty());
    assert_eq!(cursor_short(&screen(&app)).as_deref(), Some("d"));
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+b 2", "-d 1", " a 2", " x 1", " y 1", " c 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("d"));
    // `o` with one pick changes no count; the note shows the mode.
    ch(&mut app, 'o');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+b 2", "-d 1", " a 2", " x 1", " y 1", " c 1"]),
        "{text}"
    );
    assert_eq!(
        note(&app),
        "2 of 5 runs match +topic:b -topic:d \u{b7} 6 tags \u{b7} any"
    );
    // A second press on the same row inside 500 ms applies the whole query, not the tag under the cursor.
    let (x, y) = pos_of(&text, "topic:a");
    click(&mut app, x + 2, y, t0 + Duration::from_secs(2));
    click(&mut app, x + 2, y, t0 + Duration::from_millis(2_200));
    assert_eq!(app.screen(), Screen::Runs);
    let text = screen(&app);
    assert!(text.starts_with("ham \u{b7} Runs"), "{text}");
    assert_eq!(
        listed(&text, &ids),
        [ids[0].clone(), ids[3].clone()],
        "{text}"
    );
    assert!(
        bottom_two(&text)
            .0
            .starts_with("2 of 5 runs match +topic:b -topic:d"),
        "{text}"
    );
}

#[test]
fn i568_exclusion_only_enter_and_reopen() {
    let (mut app, ids) = five();
    ch(&mut app, 't');
    ch(&mut app, 'x');
    ch(&mut app, 'j');
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(short(&text), want(&["-a 3", "-b 3"]), "{text}");
    assert_eq!(cursor_short(&text).as_deref(), Some("b"));
    assert_eq!(
        note(&app),
        "1 of 5 runs match -topic:a -topic:b \u{b7} 2 tags"
    );
    // A find that no tag passes cuts only the unsigned rows: the excluded rows stay, the cursor on its tag.
    // Enter still applies the exclusions and closes.
    ch(&mut app, '/');
    type_in(&mut app, "zzz");
    key(&mut app, KeyCode::Enter);
    let text = screen(&app);
    assert_eq!(short(&text), want(&["-a 3", "-b 3"]), "{text}");
    assert_eq!(cursor_short(&text).as_deref(), Some("b"));
    assert!(key(&mut app, KeyCode::Enter).is_empty());
    let text = screen(&app);
    assert!(text.starts_with("ham \u{b7} Runs"), "{text}");
    assert_eq!(listed(&text, &ids), [ids[4].clone()], "{text}");
    assert!(
        bottom_two(&text)
            .0
            .starts_with("1 of 5 runs match -topic:a -topic:b"),
        "{text}"
    );
    // Opening again starts from the Runs list's query.
    ch(&mut app, 't');
    let text = screen(&app);
    assert_eq!(short(&text), want(&["-a 3", "-b 3"]), "{text}");
    // A change in the overlay and Esc: nothing is applied.
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(short(&text), want(&["-b 3", " a 1", " x 1"]), "{text}");
    assert_eq!(cursor_short(&text).as_deref(), Some("a"));
    key(&mut app, KeyCode::Esc);
    let text = screen(&app);
    assert!(text.starts_with("ham \u{b7} Runs"), "{text}");
    assert_eq!(listed(&text, &ids), [ids[4].clone()], "{text}");
    assert!(
        bottom_two(&text)
            .0
            .starts_with("1 of 5 runs match -topic:a -topic:b"),
        "{text}"
    );
    // Esc on the Runs list clears every part of the query: the list is whole and the overlay starts empty.
    key(&mut app, KeyCode::Esc);
    let text = screen(&app);
    assert_eq!(listed(&text, &ids), ids, "{text}");
    assert!(bottom_two(&text).0.starts_with("5 runs"), "{text}");
    ch(&mut app, 't');
    assert_eq!(note(&app), "5 runs \u{b7} 6 tags \u{b7} 1 has no tags");
    // Any of a and c, applied; Esc on the Runs list sets the mode back to All.
    ch(&mut app, ' ');
    for _ in 0..4 {
        ch(&mut app, 'j');
    }
    assert_eq!(cursor_short(&screen(&app)).as_deref(), Some("c"));
    ch(&mut app, ' ');
    assert_eq!(short(&screen(&app)), want(&["+a 1", "+c 1", " b 1"]));
    ch(&mut app, 'o');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+a 3", "+c 2", " b 3", " x 2", " y 1", " d 1"]),
        "{text}"
    );
    assert_eq!(
        note(&app),
        "4 of 5 runs match (any of +topic:a +topic:c) \u{b7} 6 tags"
    );
    key(&mut app, KeyCode::Enter);
    let text = screen(&app);
    assert_eq!(listed(&text, &ids), ids[..4].to_vec(), "{text}");
    assert!(
        bottom_two(&text)
            .0
            .starts_with("4 of 5 runs match (any of +topic:a +topic:c)"),
        "{text}"
    );
    key(&mut app, KeyCode::Esc);
    assert_eq!(listed(&screen(&app), &ids), ids);
    ch(&mut app, 't');
    assert_eq!(note(&app), "5 runs \u{b7} 6 tags \u{b7} 1 has no tags");
}

#[test]
fn i568_sort_cycle_hiding_and_cursor() {
    let (mut app, ids) = five();
    ch(&mut app, 't');
    let plain = want(&[" a 3", " b 3", " x 2", " c 2", " y 1", " d 1"]);
    assert_eq!(short(&screen(&app)), plain);
    // `s` cycles the order of the rows: newest run first (then runs, then the tag text), the tag text, and back to the runs.
    ch(&mut app, 's');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&[" a 3", " b 3", " x 2", " y 1", " c 2", " d 1"]),
        "{text}"
    );
    assert_eq!(
        note(&app),
        "5 runs \u{b7} 6 tags \u{b7} 1 has no tags \u{b7} by newest"
    );
    ch(&mut app, 's');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&[" a 3", " b 3", " c 2", " d 1", " x 2", " y 1"]),
        "{text}"
    );
    assert_eq!(
        note(&app),
        "5 runs \u{b7} 6 tags \u{b7} 1 has no tags \u{b7} by name"
    );
    // `h` hides the tags used once. The cursor's tag d is hidden: the cursor takes the row at its old position (x, the fourth row).
    for _ in 0..3 {
        ch(&mut app, 'j');
    }
    assert_eq!(cursor_short(&screen(&app)).as_deref(), Some("d"));
    ch(&mut app, 'h');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&[" a 3", " b 3", " c 2", " x 2"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("x"));
    assert_eq!(
        note(&app),
        "5 runs \u{b7} 4 tags \u{b7} 1 has no tags \u{b7} by name \u{b7} 2 used once hidden"
    );
    // Hiding off: the cursor stays on its tag.
    ch(&mut app, 'h');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&[" a 3", " b 3", " c 2", " d 1", " x 2", " y 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("x"));
    // Back to the runs order, hiding on, the cursor on the last row: it is hidden, and the old position is clamped to the last row shown.
    ch(&mut app, 's');
    assert_eq!(short(&screen(&app)), plain);
    for _ in 0..5 {
        ch(&mut app, 'j');
    }
    assert_eq!(cursor_short(&screen(&app)).as_deref(), Some("d"));
    ch(&mut app, 'h');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&[" a 3", " b 3", " x 2", " c 2"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("c"));
    // A find that leaves no row: no cursor; Enter with no pick, no exclusion and no cursor row closes and changes nothing.
    ch(&mut app, '/');
    type_in(&mut app, "^topic:d");
    key(&mut app, KeyCode::Enter);
    let text = screen(&app);
    assert!(
        short(&text).is_empty() && cursor_tag(&text).is_none(),
        "{text}"
    );
    assert!(key(&mut app, KeyCode::Enter).is_empty());
    let text = screen(&app);
    assert!(text.starts_with("ham \u{b7} Runs"), "{text}");
    assert_eq!(listed(&text, &ids), ids, "{text}");
    assert!(bottom_two(&text).0.starts_with("5 runs"), "{text}");
    // Closing and opening again keeps the order and the hiding; so does Esc on the Runs list.
    ch(&mut app, 't');
    assert_eq!(
        note(&app),
        "5 runs \u{b7} 4 tags \u{b7} 1 has no tags \u{b7} 2 used once hidden"
    );
    ch(&mut app, 's');
    ch(&mut app, 'x');
    key(&mut app, KeyCode::Enter);
    assert_eq!(
        listed(&screen(&app), &ids),
        [ids[2].clone(), ids[4].clone()]
    );
    key(&mut app, KeyCode::Esc);
    assert_eq!(listed(&screen(&app), &ids), ids);
    ch(&mut app, 't');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&[" a 3", " b 3", " x 2", " c 2"]),
        "{text}"
    );
    assert_eq!(
        note(&app),
        "5 runs \u{b7} 4 tags \u{b7} 1 has no tags \u{b7} by newest \u{b7} 2 used once hidden"
    );
    // A list whose every tag is used once, with hiding on: the table says why it is empty and the key line is `Esc back` alone.
    let mut one = app_with(
        vec![s3_only(&id(9), "2026-10-20T11:00:00Z")],
        vec![entry(&id(9), Some(&["topic:a", "topic:b"]))],
    );
    ch(&mut one, 't');
    ch(&mut one, 'h');
    let text = screen(&one);
    assert!(short(&text).is_empty(), "{text}");
    assert!(
        text.contains("Every tag here is used once and hidden: h shows them."),
        "{text}"
    );
    assert!(!text.contains("No tags yet"), "{text}");
    assert_eq!(
        bottom_two(&text),
        (
            "1 run \u{b7} 0 tags \u{b7} 2 used once hidden".to_string(),
            "Esc back".to_string()
        )
    );
    ch(&mut one, 'h');
    assert_eq!(short(&screen(&one)), want(&[" a 1", " b 1"]));
}

#[tokio::test]
async fn i568_remove_an_excluded_tag() {
    let (mut app, ids) = five();
    ch(&mut app, 't');
    ch(&mut app, 'j');
    ch(&mut app, ' ');
    ch(&mut app, 'j');
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+b 1", "-a 2", " c 1", " d 1"]),
        "{text}"
    );
    assert_eq!(cursor_short(&text).as_deref(), Some("a"));
    // `d` plans on every held run that holds the tag (runs 1, 2 and 4), not on the 2 runs its RUNS counts.
    assert!(ch(&mut app, 'd').is_empty());
    assert_eq!(note(&app), "Remove topic:a from 3 runs? y/n");
    assert_eq!(help_at(&app, 100), "y remove \u{b7} n cancel");
    let effects = ch(&mut app, 'y');
    let [Effect::EditTags { origin, batches }] = effects.as_slice() else {
        panic!("one effect, got {effects:?}");
    };
    assert_eq!(origin, &TagsOrigin::Remove { tag: t("a") });
    let sent: Vec<&str> = batches
        .iter()
        .flat_map(|b| b.edits.iter().map(|e| e.run_id.as_str()))
        .collect();
    assert_eq!(sent, [ids[0].as_str(), ids[1].as_str(), ids[3].as_str()]);
    let (api, plane) = tagsfx::api();
    let after = |run: &str| -> Vec<String> {
        let n = ids.iter().position(|i| i == run).unwrap();
        let kept: [&[&str]; 5] = [&["b", "x", "y"], &["x"], &["b", "c", "d"], &["b", "c"], &[]];
        kept[n].iter().map(|v| t(v)).collect()
    };
    plane.push(
        200,
        all_ok(&serde_json::to_value(&batches[0]).unwrap(), after),
    );
    perform_edits(&mut app, &api, &effects).await;
    // The tag left the exclusions with the runs: b is the one pick and nothing is excluded.
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+b 3", " c 2", " x 1", " y 1", " d 1"]),
        "{text}"
    );
    assert_eq!(note(&app), "removed topic:a from 3 runs");
    key(&mut app, KeyCode::Enter);
    let text = screen(&app);
    assert_eq!(
        listed(&text, &ids),
        [ids[0].clone(), ids[2].clone(), ids[3].clone()],
        "{text}"
    );
    let summary = bottom_two(&text).0;
    assert!(
        summary.starts_with("3 of 5 runs match +topic:b") && !summary.contains("-topic:a"),
        "{text}"
    );
}

const FULL: &str = "Space pick \u{b7} x not \u{b7} Enter show runs \u{b7} / find \u{b7} d remove \u{b7} r reload \u{b7} o any \u{b7} s sort \u{b7} h once \u{b7} Esc back";

fn cells(line: &str) -> usize {
    ratatui::text::Span::raw(line.to_string()).width()
}

#[test]
fn i568_key_line_at_80_and_200_columns() {
    let (mut app, _) = five();
    ch(&mut app, 't');
    // 200 columns hold every item.
    assert_eq!(help_at(&app, 200), FULL);
    // 80 columns: whole items are cut from the right of the others, and Esc stays whole at the end.
    let at80 = "Space pick \u{b7} x not \u{b7} Enter show runs \u{b7} / find \u{b7} d remove \u{b7} r reload \u{b7} Esc back";
    assert_eq!(cells(at80), 78);
    assert_eq!(help_at(&app, 80), at80);
    // 100 columns hold two more items; the whole line needs 104 cells.
    assert_eq!(cells(FULL), 104);
    assert_eq!(
        help_at(&app, 100),
        "Space pick \u{b7} x not \u{b7} Enter show runs \u{b7} / find \u{b7} d remove \u{b7} r reload \u{b7} o any \u{b7} s sort \u{b7} Esc back"
    );
    assert_eq!(
        help_at(&app, 103),
        "Space pick \u{b7} x not \u{b7} Enter show runs \u{b7} / find \u{b7} d remove \u{b7} r reload \u{b7} o any \u{b7} s sort \u{b7} Esc back"
    );
    assert_eq!(help_at(&app, 104), FULL);
    for w in [40u16, 60, 79, 80, 99, 100, 103, 104, 120, 200] {
        let line = help_at(&app, w);
        assert!(cells(&line) <= usize::from(w), "{w}: {line:?}");
        assert!(line.ends_with("Esc back"), "{w}: {line:?}");
        assert!(
            FULL.starts_with(
                line.trim_end_matches("Esc back")
                    .trim_end_matches(" \u{b7} ")
            ),
            "{w}: {line:?}"
        );
    }
    // While the find has text the Esc item reads `Esc clears the find`, and it is kept first.
    ch(&mut app, '/');
    type_in(&mut app, "a");
    key(&mut app, KeyCode::Enter);
    let text = screen_text(&app, 200, 30);
    assert_eq!(
        bottom_two(&text).1,
        FULL.replace("Esc back", "Esc clears the find")
    );
    let at80 = help_at(&app, 80);
    assert_eq!(
        at80,
        "Space pick \u{b7} x not \u{b7} Enter show runs \u{b7} / find \u{b7} d remove \u{b7} Esc clears the find"
    );
    // Every item drawn is a chip that presses its key: the four new letters included. The overlay's regions are the ones pushed after its
    // shield (the Runs screen under it pushed its own chips first).
    let text = screen_text(&app, 200, 30);
    let row = u16::try_from(text.lines().count() - 1).unwrap();
    let map = app.hit_map();
    let shield = map
        .regions()
        .iter()
        .rposition(|r| matches!(r.target, ham::tui::mouse::Target::Block))
        .unwrap();
    let chips: Vec<&str> = map.regions()[shield..]
        .iter()
        .filter(|r| r.rect.y == row && matches!(r.target, ham::tui::mouse::Target::Key(_)))
        .map(|r| r.key)
        .collect();
    assert_eq!(
        chips,
        ["Space", "x", "Enter", "/", "d", "r", "o", "s", "h", "Esc"]
    );
}

#[test]
fn d568qfix_the_find_keeps_picked_and_excluded_rows_drawn() {
    // Issue 568: the find cuts only the rows that are neither picked nor excluded, as at the base.
    let (mut app, _) = five();
    ch(&mut app, 't');
    ch(&mut app, ' ');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+a 3", " b 2", " x 2", " y 1", " c 1"]),
        "{text}"
    );
    ch(&mut app, 'j');
    ch(&mut app, 'j');
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(
        short(&text),
        want(&["+a 1", "-x 2", " b 1", " c 1"]),
        "{text}"
    );
    ch(&mut app, '/');
    type_in(&mut app, "^topic:c");
    let text = screen(&app);
    assert_eq!(short(&text), want(&["+a 1", "-x 2", " c 1"]), "{text}");
    assert!(
        note(&app).starts_with("1 of 5 runs match +topic:a -topic:x \u{b7} 4 tags"),
        "{text}"
    );
    // A find that no tag passes still shows the picked and the excluded row.
    for _ in 0.."^topic:c".len() {
        key(&mut app, KeyCode::Backspace);
    }
    type_in(&mut app, "zzz");
    let text = screen(&app);
    assert_eq!(short(&text), want(&["+a 1", "-x 2"]), "{text}");
    assert!(
        note(&app).starts_with("1 of 5 runs match +topic:a -topic:x \u{b7} 4 tags"),
        "{text}"
    );
}

#[test]
fn d568qfix_an_exclusion_alone_gives_the_narrowed_runs_help_line() {
    // The user guide: "While a filter, a picked tag or an excluded tag narrows the list, the help line reads ...". An exclusion alone,
    // applied from the explorer, gives the Runs list the narrowed help line (`/ edit`, `Esc clears`); Esc clears it and the line is whole.
    let (mut app, _) = five();
    let whole = bottom_two(&screen_text(&app, 120, 30)).1;
    assert!(whole.starts_with("n new run \u{b7} "), "{whole}");
    ch(&mut app, 't');
    ch(&mut app, 'x');
    key(&mut app, KeyCode::Enter);
    let text = screen_text(&app, 120, 30);
    assert!(text.starts_with("ham \u{b7} Runs"), "{text}");
    assert!(
        bottom_two(&text).1.starts_with(
            "Enter open \u{b7} \u{2191}\u{2193} \u{b7} / edit \u{b7} Esc clears \u{b7} t tags"
        ),
        "{text}"
    );
    key(&mut app, KeyCode::Esc);
    assert_eq!(bottom_two(&screen_text(&app, 120, 30)).1, whole);
}

#[test]
fn d568qfix_hidden_text_only_without_find_text() {
    // The user guide: "When hiding leaves no tag to show and no find text is typed, the box says `Every tag here is used once and hidden:
    // h shows them.`" With find text that leaves no row, the box names the find instead.
    let mut one = app_with(
        vec![s3_only(&id(9), "2026-10-20T11:00:00Z")],
        vec![entry(&id(9), Some(&["topic:a", "topic:b"]))],
    );
    ch(&mut one, 't');
    ch(&mut one, 'h');
    assert!(screen(&one).contains("Every tag here is used once and hidden: h shows them."));
    ch(&mut one, '/');
    type_in(&mut one, "topic");
    let text = screen(&one);
    assert!(short(&text).is_empty(), "{text}");
    assert!(text.contains("No tag matches \"topic\"."), "{text}");
    assert!(!text.contains("used once and hidden: h shows"), "{text}");
}

#[test]
fn i568_letters_are_text_in_the_find() {
    let (mut app, _) = five();
    ch(&mut app, 't');
    ch(&mut app, '/');
    // x, o, s and h typed in the find line are its text: nothing is excluded, the mode stays, the order stays and nothing is hidden.
    type_in(&mut app, "xosh");
    let text = screen(&app);
    assert_eq!(bottom_two(&text).1, "/xosh", "{text}");
    assert!(short(&text).is_empty(), "{text}");
    assert_eq!(
        note(&app),
        "5 runs \u{b7} 6 tags \u{b7} 1 has no tags \u{b7} find \"xosh\""
    );
    for _ in 0..4 {
        key(&mut app, KeyCode::Backspace);
    }
    type_in(&mut app, "x");
    let text = screen(&app);
    assert_eq!(short(&text), want(&[" x 2"]), "{text}");
    assert_eq!(
        note(&app),
        "5 runs \u{b7} 6 tags \u{b7} 1 has no tags \u{b7} find \"x\""
    );
    // Once the find line is closed the letters are keys again.
    key(&mut app, KeyCode::Enter);
    ch(&mut app, 'x');
    let text = screen(&app);
    assert_eq!(short(&text), want(&["-x 2"]), "{text}");
    assert_eq!(
        note(&app),
        "3 of 5 runs match -topic:x \u{b7} 5 tags \u{b7} find \"x\""
    );
}
