//! The panel of prompt help on the New run form: which rows of the helper's suggestion and of the typed text it shows in the room
//! it has. The suggestion stands first and is never cut. When it has more rows than the panel, it scrolls and the typed text is left
//! out. When it fits and the typed text does not, the typed text is cut and its last row ends in a mark. `s` sends the suggestion only
//! once its last row has been on the screen ([`EndSeen`]), so that nobody sends a text they could not read. A window that leaves the
//! panel no row shows nothing of the suggestion; until its last row was on a screen the keys line then says to make the window taller.

use super::transcript::wrap_text;
use ham_core::sanitize::sanitize_line;
use ratatui::text::Span;

/// The title of the panel.
pub const TITLE: &str = "Prompt help: nothing is sent yet";
/// The words before the suggestion and before the typed text.
pub const SUGGESTED: &str = "Suggested  ";
pub const YOURS: &str = "Yours      ";
/// The keys line under a suggestion that is whole on the screen.
pub const KEYS_WHOLE: &str = "Enter send yours · s send the suggestion · Esc back to the form";
/// The same line in the prompt view of the New run screen: Esc drops the ask and leaves the person in the prompt view, not on the
/// form.
pub const KEYS_WHOLE_PROMPT: &str =
    "Enter send yours · s send the suggestion · Esc back to your prompt";
/// The keys line while the last row of a longer suggestion has not been on the screen: `s` starts nothing yet.
pub const KEYS_REACH: &str =
    "↑↓ PgUp PgDn scroll to the end, then s sends it · Enter send yours · Esc back";
/// The keys line of a longer suggestion whose last row has been on the screen.
pub const KEYS_SCROLL: &str =
    "Enter send yours · s send the suggestion · ↑↓ PgUp PgDn scroll · Esc back";
/// The keys line while the panel has no row for the suggestion and the last row of the suggestion has not been on the screen: `s` starts
/// nothing, and only a taller window brings the suggestion onto the screen.
pub const KEYS_TALLER: &str =
    "Make the window taller to read the suggestion · Enter send yours · Esc back";
/// The keys line of the question about AWS data review while it is whole on the screen, and while it has more rows than its box.
pub const KEYS_REVIEW: &str = "y agree and start · n or Esc cancel";
pub const KEYS_REVIEW_SCROLL: &str =
    "↑↓ PgUp PgDn read the question · y agree and start · n or Esc cancel";
/// The most rows of text the panel takes.
pub const MAX_ROWS: usize = 40;
/// The mark at the end of a typed text that is cut.
const CUT: char = '…';

/// Whether the last row of the suggestion has been on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EndSeen {
    /// Not yet: `s` sends nothing.
    #[default]
    No,
    /// The answer came while the form on the screen had room for the whole suggestion: the frame that follows the answer shows it.
    /// A frame that does not show the last row takes this back.
    Fits,
    /// A frame showed it.
    Shown,
}

/// What the panel shows in the rows it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The rows to draw, top to bottom.
    pub lines: Vec<String>,
    /// The rows the suggestion has at this width.
    pub total: usize,
    /// The first row of the suggestion that is shown, counted from 0.
    pub first: usize,
    /// How many rows of the suggestion are shown.
    pub shown: usize,
    /// The largest `first`: 0 for a suggestion that fits.
    pub max_first: usize,
}

impl View {
    /// Whether the suggestion has more rows than the panel.
    pub fn scrolls(&self) -> bool {
        self.max_first > 0
    }

    /// Whether the last row of the suggestion is among the rows shown.
    pub fn end_shown(&self) -> bool {
        self.shown > 0 && self.first + self.shown == self.total
    }

    /// The rows a page key moves: the rows shown less one, so that one row of the page before stays on the screen.
    pub fn page(&self) -> usize {
        self.shown.saturating_sub(1).max(1)
    }

    /// The first row after a key moved the window by `rows` (up when negative), kept inside the suggestion.
    pub fn moved(&self, rows: isize) -> usize {
        self.first.saturating_add_signed(rows).min(self.max_first)
    }

    /// The words on the panel's lower edge while the suggestion scrolls: where the window stands, and that text is below it.
    pub fn place(&self) -> Option<String> {
        if !self.scrolls() {
            return None;
        }
        let below = if self.end_shown() {
            ""
        } else {
            " · more below"
        };
        Some(format!(
            "lines {}-{} of {}{below}",
            self.first + 1,
            self.first + self.shown,
            self.total
        ))
    }
}

/// The panel's rows for the suggestion `suggested` and the typed text `yours` in `rows` rows of `width` columns, with the window onto a
/// longer suggestion starting at its row `offset` (kept inside the suggestion).
pub fn view(suggested: &str, yours: &str, width: usize, rows: usize, offset: usize) -> View {
    let sug = rows_of(SUGGESTED, suggested, width);
    let total = sug.len();
    if rows == 0 || total == 0 || total > rows {
        return window(sug, rows, offset);
    }
    let mut lines = sug;
    let left = rows - total;
    let mut mine = rows_of(YOURS, yours, width);
    if mine.len() > left {
        mine.truncate(left);
        if let Some(last) = mine.last_mut() {
            *last = marked(last, width);
        }
    }
    lines.extend(mine);
    View {
        lines,
        total,
        first: 0,
        shown: total,
        max_first: 0,
    }
}

/// The rows of `text` alone in `rows` rows of `width` columns, a window from its row `offset` when it has more: the question about AWS data
/// review, which has more rows than its box on a short terminal (issue 1490).
pub fn text_view(text: &str, width: usize, rows: usize, offset: usize) -> View {
    window(rows_of("", text, width), rows, offset)
}

/// The window of `rows` rows onto `text` from its row `offset`, kept inside the text.
fn window(text: Vec<String>, rows: usize, offset: usize) -> View {
    let total = text.len();
    if rows == 0 || total == 0 {
        return View {
            lines: Vec::new(),
            total,
            first: 0,
            shown: 0,
            max_first: 0,
        };
    }
    let max_first = total.saturating_sub(rows);
    let first = offset.min(max_first);
    let shown = rows.min(total);
    View {
        lines: text[first..first + shown].to_vec(),
        total,
        first,
        shown,
        max_first,
    }
}

/// `text` after `label`, wrapped to `width` columns. The line breaks of the text stay line breaks; every line is cleaned as a cell is.
fn rows_of(label: &str, text: &str, width: usize) -> Vec<String> {
    let clean: Vec<String> = text.trim_end().split('\n').map(sanitize_line).collect();
    wrap_text(&format!("{label}{}", clean.join("\n")), width)
}

/// `row` with the mark of a cut at its end, within `width` columns.
fn marked(row: &str, width: usize) -> String {
    let mut out = row.to_string();
    while !out.is_empty() && Span::raw(out.as_str()).width() + 1 > width {
        out.pop();
    }
    out.push(CUT);
    out
}
