//! The story check: which parts of a story for a run are there. A story is Markdown with the headings Goal, Acceptance
//! criteria, Test criteria, Edge cases and Must not change, the words a run's goal card reads. [`check`] reads the text and says, for each
//! part, whether its heading is there with at least one list item under it ([`State::Present`]), there without one ([`State::Empty`]) or
//! not there ([`State::Missing`]). Acceptance criteria, test criteria and edge cases are required ([`REQUIRED`]); a goal and what must not
//! change are suggestions.
//!
//! What counts:
//! - A part heading is an ATX heading of level 1 to 3 (at most three spaces, one to three `#`, then a blank or the end of the line) whose
//!   title is a part's name, case and runs of blanks ignored, with an optional closing run of `#` and a trailing `:`.
//! - A part runs to the next heading of the same or a higher level, or to the next part heading of any level; a deeper heading that is no
//!   part keeps its items in the part.
//! - An item is a list line with text: `-`, `*` or `+`, or a number with `.` or `)`, then a blank, at any indent (nested items count too). A
//!   task box (`[ ]`, `[x]`) alone is no text. A thematic break (`---`, `* * *`) is no item, and neither is prose.
//! - Fenced code blocks (``` or ~~~) are skipped. Setext headings (a line underlined with `=` or `-`) are not read.
//!
//! The check is advice. It uses no model, no network and no clock, and the same text gives the same report byte for byte. It never blocks
//! a start, sets no outcome label and says nothing about the code. `ham lifecycle story <file>` prints it (`ham::lifecycle_cmd`).

use serde_json::{Value, json};

/// How many parts are required: acceptance criteria, test criteria and edge cases.
pub const REQUIRED: usize = 3;

/// The last line of every report.
pub const ADVICE_NOTE: &str = "Advice only: this check never blocks a start, sets no outcome label and says nothing about whether the code is right.";

/// One part of a story, in the order of the template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Goal,
    AcceptanceCriteria,
    TestCriteria,
    EdgeCases,
    MustNotChange,
}

impl Part {
    /// Every part, in the order of the template and of the report.
    pub const ALL: [Part; 5] = [
        Part::Goal,
        Part::AcceptanceCriteria,
        Part::TestCriteria,
        Part::EdgeCases,
        Part::MustNotChange,
    ];

    /// The heading of the part as the template writes it.
    pub fn heading(self) -> &'static str {
        match self {
            Part::Goal => "Goal",
            Part::AcceptanceCriteria => "Acceptance criteria",
            Part::TestCriteria => "Test criteria",
            Part::EdgeCases => "Edge cases",
            Part::MustNotChange => "Must not change",
        }
    }

    /// The name of the part in the JSON report.
    pub fn key(self) -> &'static str {
        match self {
            Part::Goal => "goal",
            Part::AcceptanceCriteria => "acceptanceCriteria",
            Part::TestCriteria => "testCriteria",
            Part::EdgeCases => "edgeCases",
            Part::MustNotChange => "mustNotChange",
        }
    }

    /// Whether a story needs the part; a goal and what must not change are suggestions.
    pub fn required(self) -> bool {
        matches!(
            self,
            Part::AcceptanceCriteria | Part::TestCriteria | Part::EdgeCases
        )
    }

    /// One example item of the part, as the advice shows it.
    pub fn example(self) -> &'static str {
        match self {
            Part::Goal => "- A user can download the monthly report as a CSV file.",
            Part::AcceptanceCriteria => {
                "- The export has one header line and one line per row of the report."
            }
            Part::TestCriteria => {
                "- A unit test exports a report of 3 rows and compares the file byte for byte."
            }
            Part::EdgeCases => "- An empty report exports the header line only.",
            Part::MustNotChange => "- The JSON export keeps its fields and their order.",
        }
    }

    /// The part whose heading `title` is: case and runs of blanks ignored.
    fn of_title(title: &str) -> Option<Part> {
        let words: Vec<String> = title.split_whitespace().map(str::to_lowercase).collect();
        let title = words.join(" ");
        Part::ALL
            .into_iter()
            .find(|p| p.heading().to_lowercase() == title)
    }
}

/// What the story holds of one part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No heading of the part.
    Missing,
    /// The heading, and no list item under it.
    Empty,
    /// The heading with `items` list items under it (one or more).
    Present { items: usize },
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Missing => "missing",
            State::Empty => "empty",
            State::Present { .. } => "present",
        }
    }

    fn items(self) -> usize {
        match self {
            State::Present { items } => items,
            State::Missing | State::Empty => 0,
        }
    }
}

/// The check of one story: the state of each part, in the order of [`Part::ALL`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    states: [State; 5],
}

impl Report {
    /// The state of `part`.
    pub fn state(&self, part: Part) -> State {
        self.states[index(part)]
    }

    /// How many of the [`REQUIRED`] parts are present with at least one item.
    pub fn required_present(&self) -> usize {
        Part::ALL
            .into_iter()
            .filter(|p| p.required() && matches!(self.state(*p), State::Present { .. }))
            .count()
    }

    /// The report as lines: one per part, the summary, then [`ADVICE_NOTE`]. It holds no text of the story, only the fixed words and
    /// the counts.
    pub fn text(&self) -> String {
        let mut o = String::new();
        for part in Part::ALL {
            o.push_str(&line(part, self.state(part)));
            o.push('\n');
        }
        o.push_str(&format!(
            "{} of {REQUIRED} required parts present.\n",
            self.required_present()
        ));
        o.push_str(ADVICE_NOTE);
        o.push('\n');
        o
    }

    /// The report as one JSON object: `parts` (each with `part`, `heading`, `required`, `state` and `items`), `required`,
    /// `requiredPresent` and `advice`.
    pub fn json(&self) -> Value {
        let parts: Vec<Value> = Part::ALL
            .into_iter()
            .map(|p| {
                let s = self.state(p);
                json!({
                    "part": p.key(),
                    "heading": p.heading(),
                    "required": p.required(),
                    "state": s.word(),
                    "items": s.items(),
                })
            })
            .collect();
        json!({
            "parts": parts,
            "required": REQUIRED,
            "requiredPresent": self.required_present(),
            "advice": ADVICE_NOTE,
        })
    }
}

fn index(part: Part) -> usize {
    match part {
        Part::Goal => 0,
        Part::AcceptanceCriteria => 1,
        Part::TestCriteria => 2,
        Part::EdgeCases => 3,
        Part::MustNotChange => 4,
    }
}

/// The line of one part: its state, and for a part that is missing or empty what to add.
fn line(part: Part, state: State) -> String {
    let name = part.heading();
    let kind = if part.required() {
        ""
    } else {
        " (a suggestion)"
    };
    let example = part.example();
    match state {
        State::Present { items: 1 } => format!("{name}: present, 1 item."),
        State::Present { items } => format!("{name}: present, {items} items."),
        State::Missing => format!(
            "{name}: missing{kind}. Add the heading \"## {name}\" with at least one list item, for example: {example}"
        ),
        State::Empty => format!(
            "{name}: empty{kind}. Add at least one list item under the heading, for example: {example}"
        ),
    }
}

/// Checks the story `text`: see the module documentation for what counts.
pub fn check(text: &str) -> Report {
    let mut states = [State::Missing; 5];
    // The open part and the level of its heading.
    let mut open: Option<(Part, usize)> = None;
    // The open fence: its character and the length of its run.
    let mut fence: Option<(char, usize)> = None;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some((c, n)) = fence {
            if closes_fence(line, c, n) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = opens_fence(line) {
            fence = Some(f);
            continue;
        }
        if let Some((level, title)) = heading(line) {
            match Part::of_title(title).filter(|_| level <= 3) {
                Some(part) => {
                    let i = index(part);
                    if states[i] == State::Missing {
                        states[i] = State::Empty;
                    }
                    open = Some((part, level));
                }
                None if open.is_some_and(|(_, at)| level <= at) => open = None,
                None => {}
            }
            continue;
        }
        if let Some((part, _)) = open
            && is_item(line)
        {
            let i = index(part);
            states[i] = State::Present {
                items: states[i].items() + 1,
            };
        }
    }
    Report { states }
}

/// The indent of a block line: at most three spaces, else `None`.
fn unindent(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    (line.len() - rest.len() <= 3).then_some(rest)
}

fn run_of(s: &str, c: char) -> usize {
    s.chars().take_while(|x| *x == c).count()
}

fn opens_fence(line: &str) -> Option<(char, usize)> {
    let rest = unindent(line)?;
    ['`', '~']
        .into_iter()
        .map(|c| (c, run_of(rest, c)))
        .find(|(_, n)| *n >= 3)
}

fn closes_fence(line: &str, c: char, n: usize) -> bool {
    unindent(line)
        .is_some_and(|rest| run_of(rest, c) >= n && rest.trim_start_matches(c).trim().is_empty())
}

/// An ATX heading: its level (1 to 6) and its title without the closing run of `#` and a trailing `:`.
fn heading(line: &str) -> Option<(usize, &str)> {
    let rest = unindent(line)?;
    let level = run_of(rest, '#');
    if !(1..=6).contains(&level) {
        return None;
    }
    let after = &rest[level..];
    if !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    let mut title = after.trim();
    let closed = title.trim_end_matches('#');
    if closed.is_empty() || closed.ends_with([' ', '\t']) {
        title = closed.trim_end();
    }
    Some((level, title.strip_suffix(':').unwrap_or(title).trim_end()))
}

/// A list line with text: `-`, `*` or `+`, or one to nine digits with `.` or `)`, then a blank and text (a task box alone is no text).
fn is_item(line: &str) -> bool {
    let rest = line.trim_start_matches([' ', '\t']);
    let squeezed: String = rest.chars().filter(|c| !matches!(c, ' ' | '\t')).collect();
    if squeezed.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|m| squeezed.chars().all(|c| c == *m))
    {
        return false;
    }
    let body = if let Some(b) = rest.strip_prefix(['-', '*', '+']) {
        b
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return false;
        }
        match rest[digits..].strip_prefix(['.', ')']) {
            Some(b) => b,
            None => return false,
        }
    };
    if !body.starts_with([' ', '\t']) {
        return false;
    }
    let body = body.trim();
    let body = ["[ ]", "[x]", "[X]"]
        .iter()
        .find_map(|b| body.strip_prefix(b))
        .unwrap_or(body)
        .trim();
    !body.is_empty()
}
