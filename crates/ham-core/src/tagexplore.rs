//! The model of the tag explorer: what the overlay on the Runs screen shows, as pure functions over the rows the
//! client already holds. No terminal, network or AWS code, and nothing is kept on disk (invariant 5).
//!
//! * **Rows.** A [`Held`] is a held run row reduced to what the explorer needs: the run id, the time the run was created and its
//!   effective tags (the list of `GET /v1/runs`, or the derived project when an older backend sent none). [`TagIndex::build`] reads the
//!   rows once. A run listed twice counts once (the first listing); a tag named twice on a run counts once. A tag that is not text the
//!   screen can draw as it is (anything but printable ASCII without spaces, such as an escape sequence, a control, invisible or
//!   look-alike character; one over [`MAX_TAG_LEN`] bytes; a credential shape) is never counted, picked or drawn; [`TagIndex::dropped`]
//!   says how many were left out, and a run left with no tag is a run without tags. A pick that is not such text is ignored by the
//!   table, [`TagIndex::matching`] and the note alike, so no pick can filter the runs without a row that shows it.
//! * **Query.** A [`TagQuery`] holds picks, exclusions and a [`Mode`]: `All` keeps the runs that hold every pick, `Any` the runs
//!   that hold one at least; a run that holds an exclusion is left out. Each list keeps its order and each tag once; a tag in both lists is
//!   excluded only. [`TagQuery::admits`] is its one meaning for a run, which the Runs filter reads too, and [`TagQuery::words`] writes it
//!   (`+a +b -c`, `(any of +a +b) -c`). A pick no held run has empties the result in `All` and adds nothing in `Any`; a query of absent
//!   picks only matches no run.
//! * **View.** [`TagIndex::table`] gives the table of a query laid out by a [`Shape`] (the [`Sort`] of the rows that are neither picked nor
//!   excluded, and whether the tags used once are hidden). P is the runs that meet the picks and M the runs of P without an exclusion
//!   ([`View::matched`]). A tag counts the runs of M that hold it and an excluded tag the runs of P it takes out; the age ([`TagStat::last`])
//!   reads from the same runs. Order: picked tags, then excluded tags, each by runs descending, the newest run first and the tag text; then the
//!   others by the sort (runs, newest or name). A tag that is neither picked nor excluded and has no run is left out; a picked or excluded tag
//!   always shows, so a pick that matches nothing stays on screen and can be dropped. With hiding on, the other tags on one run are hidden
//!   ([`Table::hidden`]). The find line ([`find_matches`]) then cuts the other tags: every word must occur in the tag, ignoring case as the
//!   Runs filter does; a word that starts with `^` must begin the tag. A picked tag is never cut by the find, nor an excluded one. The find
//!   is cut at the Runs filter's query length and repeated words count
//!   once. [`View::tag_count`] is the number of tags shown before the find cut (so the note does not change while someone types),
//!   [`View::untagged`] counts every held run without a tag, whatever the query. [`TagIndex::view`] is the table of picks alone in today's
//!   order.
//! * **Runs.** [`TagIndex::matching_query`] lists the run ids a query keeps, in row order, and [`TagIndex::matching`] those that hold all the
//!   picked tags; [`remove_plan`] lists the run ids that hold one tag and [`batches`] cuts them for the edit route; [`note_text`] and
//!   [`query_note`] word the line under the table as the Runs summary does (`12 of 212 runs match +project:billing-export · 10 tags`).
//!
//! The tag text is compared as it is held; picks match a held tag exactly.
//!
//! * **Meaning**. [`TagIndex::view_with`] takes the owner's synonym dictionary ([`Synonyms`], keyed by
//!   `runtag::grammar::key_of`): the find line then accepts a tag when each word occurs in the tag or in any one of its synonyms
//!   ([`find_matches_with`]; folded, a word with `^` must begin the tag or that synonym). The synonyms are looked up only for the tags the
//!   held rows hold, so a dictionary entry never makes a row or a pick, and a tag removed from every run is never shown again.
//!   [`matched_by_meaning`] names the synonym a tag passed through when its own text does not pass. [`TagIndex::view`] is
//!   `view_with` with no dictionary: label-only matching, as before.

use crate::redact::redact_tokens;
use crate::search::{MAX_QUERY_CHARS, fold};
use harness_protocol::common::parse_utc_unix;
use std::collections::{HashMap, HashSet};

/// The synonym dictionary the explorer reads: a tag's comparison key (`runtag::grammar::key_of`) to its synonyms.
pub type Synonyms = HashMap<String, Vec<String>>;

/// A held run row, as the explorer reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub run_id: String,
    /// RFC 3339 UTC time the run was created.
    pub created_at: String,
    /// The effective tags of the run.
    pub tags: Vec<String>,
}

/// One row of the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagStat {
    pub tag: String,
    /// Runs that hold the tag, inside the runs that match the query (for an excluded tag: inside the runs that meet the picks).
    pub runs: usize,
    /// Age of the newest of those runs (`59s`, `5m`, `3h`, `2d`, `2w`; `-` when a time cannot be read), empty when there is none.
    pub last: String,
}

/// The table and the counts under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub rows: Vec<TagStat>,
    /// Runs the query keeps (all runs with no pick and no exclusion).
    pub matched: usize,
    /// Runs held.
    pub held: usize,
    /// Tags shown before the find cut them (picked and excluded tags, absent ones included, and the others neither at 0 nor hidden).
    pub tag_count: usize,
    /// Held runs with no tag at all.
    pub untagged: usize,
}

#[derive(Clone, Debug)]
struct RowInfo {
    run_id: String,
    created: Option<i64>,
}

#[derive(Clone, Debug)]
struct TagInfo {
    text: String,
    folded: String,
    /// Indices of the rows that hold the tag, ascending.
    rows: Vec<usize>,
}

/// The held rows, read once: tags to rows and rows to tags.
#[derive(Clone, Debug, Default)]
pub struct TagIndex {
    rows: Vec<RowInfo>,
    row_tags: Vec<Vec<usize>>,
    tags: Vec<TagInfo>,
    by_text: HashMap<String, usize>,
    untagged: usize,
    dropped: usize,
}

/// The longest tag, in bytes, that is counted. The grammar allows 48; a tag over this is not a tag any writer makes.
pub const MAX_TAG_LEN: usize = 128;

/// True when the tag is text that can be counted, picked and drawn as it is: printable ASCII without a space (so no escape sequence,
/// control, invisible, wide or look-alike character), at most [`MAX_TAG_LEN`] bytes, and nothing `redact_tokens` would hide.
fn displayable(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= MAX_TAG_LEN
        && tag.chars().all(|c| c.is_ascii_graphic())
        && redact_tokens(tag) == tag
}

/// The words of a find line: `(starts the tag, folded text)`. A lone `^` holds nothing back.
struct Words(Vec<(bool, String)>);

impl Words {
    fn new(find: &str) -> Words {
        // Cut as the Runs filter's matcher cuts a query, and repeated words count once, so the cost of a line is bounded by what a
        // person can type.
        let find: String = find.chars().take(MAX_QUERY_CHARS).collect();
        let mut words: Vec<(bool, String)> = find
            .split_whitespace()
            .filter_map(|w| {
                let (prefix, rest) = match w.strip_prefix('^') {
                    Some(rest) => (true, rest),
                    None => (false, w),
                };
                (!rest.is_empty()).then(|| (prefix, fold(rest)))
            })
            .collect();
        words.sort_unstable();
        words.dedup();
        Words(words)
    }

    fn accepts(&self, folded_tag: &str) -> bool {
        self.0.iter().all(|word| Self::holds(folded_tag, word))
    }

    fn holds(folded: &str, (prefix, word): &(bool, String)) -> bool {
        if *prefix {
            folded.starts_with(word.as_str())
        } else {
            folded.contains(word.as_str())
        }
    }

    /// Every word occurs in the tag or in any one of its synonyms (each word may come from another one); all texts already folded.
    fn accepts_with(&self, folded_tag: &str, folded_synonyms: &[String]) -> bool {
        self.0.iter().all(|word| {
            Self::holds(folded_tag, word) || folded_synonyms.iter().any(|s| Self::holds(s, word))
        })
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// True when `tag` passes the find line: every word is found in it, ignoring case; a word that starts with `^` must begin the tag.
/// An empty find (or one of blanks) passes every tag.
pub fn find_matches(tag: &str, find: &str) -> bool {
    Words::new(find).accepts(&fold(tag))
}

/// How the picks combine: `All` (the default) keeps the runs that hold every pick, `Any` the runs that hold at least one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    All,
    Any,
}

/// The tag query the explorer and the Runs list share: picks, exclusions and the mode. Each list keeps the order the tags came
/// in and holds each tag once; a tag in both lists is an exclusion only. [`TagQuery::admits`] is the one meaning of the query for one run:
/// [`TagIndex`] and [`crate::runfilter::RunsFilter::matches`] both read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagQuery {
    picks: Vec<String>,
    exclusions: Vec<String>,
    mode: Mode,
}

/// Each tag once, in the order it first came.
fn once(tags: Vec<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    tags.into_iter()
        .filter(|t| seen.insert(t.clone()))
        .collect()
}

impl TagQuery {
    /// A query of `picks`, `exclusions` and `mode`: each list once per tag, in its order; a tag in both lists is excluded only.
    pub fn new(picks: Vec<String>, exclusions: Vec<String>, mode: Mode) -> TagQuery {
        let exclusions = once(exclusions);
        let picks = once(picks)
            .into_iter()
            .filter(|p| !exclusions.contains(p))
            .collect();
        TagQuery {
            picks,
            exclusions,
            mode,
        }
    }

    /// The picks of today's explorer: these picks, `All`, no exclusion.
    pub fn picks_only(picks: Vec<String>) -> TagQuery {
        TagQuery::new(picks, Vec::new(), Mode::All)
    }

    pub fn picks(&self) -> &[String] {
        &self.picks
    }

    pub fn exclusions(&self) -> &[String] {
        &self.exclusions
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// No pick and no exclusion (the mode alone narrows nothing).
    pub fn is_empty(&self) -> bool {
        self.picks.is_empty() && self.exclusions.is_empty()
    }

    pub fn is_picked(&self, tag: &str) -> bool {
        self.picks.iter().any(|p| p == tag)
    }

    pub fn is_excluded(&self, tag: &str) -> bool {
        self.exclusions.iter().any(|x| x == tag)
    }

    /// `Space`: a picked tag is dropped from the picks; any other tag is picked and leaves the exclusions.
    pub fn toggle_pick(&mut self, tag: &str) {
        if self.is_picked(tag) {
            self.picks.retain(|p| p != tag);
        } else {
            self.exclusions.retain(|x| x != tag);
            self.picks.push(tag.to_string());
        }
    }

    /// `x`: an excluded tag is dropped from the exclusions; any other tag is excluded and leaves the picks.
    pub fn toggle_exclusion(&mut self, tag: &str) {
        if self.is_excluded(tag) {
            self.exclusions.retain(|x| x != tag);
        } else {
            self.picks.retain(|p| p != tag);
            self.exclusions.push(tag.to_string());
        }
    }

    /// `o`: `All` becomes `Any` and back.
    pub fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            Mode::All => Mode::Any,
            Mode::Any => Mode::All,
        };
    }

    /// The tag leaves both lists (a removal of it from every held run succeeded).
    pub fn forget(&mut self, tag: &str) {
        self.picks.retain(|p| p != tag);
        self.exclusions.retain(|x| x != tag);
    }

    /// Whether a run whose tags `has` answers for is in the result: it meets the picks (every run with no pick; in `All` it holds every
    /// pick, in `Any` at least one) and holds no exclusion. A run without tags meets the picks only when there is no pick.
    pub fn admits(&self, has: impl Fn(&str) -> bool) -> bool {
        let picked = self.picks.is_empty()
            || match self.mode {
                Mode::All => self.picks.iter().all(|p| has(p)),
                Mode::Any => self.picks.iter().any(|p| has(p)),
            };
        picked && !self.exclusions.iter().any(|x| has(x))
    }

    /// The query as the note and the Runs summary write it, each tag through `show`: `+a +b -c` in `All`, `(any of +a +b) -c` in `Any`
    /// with two picks or more, `-c` with exclusions only; empty for an empty query.
    pub fn words(&self, show: impl Fn(&str) -> String) -> String {
        let picks: Vec<String> = self.picks.iter().map(|p| format!("+{}", show(p))).collect();
        let mut parts: Vec<String> = Vec::new();
        if self.mode == Mode::Any && picks.len() >= 2 {
            parts.push(format!("(any of {})", picks.join(" ")));
        } else {
            parts.extend(picks);
        }
        parts.extend(self.exclusions.iter().map(|x| format!("-{}", show(x))));
        parts.join(" ")
    }

    /// The same query with only the tags the table could show (a tag that is not drawable text filters nothing in the index).
    fn drawable(&self) -> TagQuery {
        TagQuery {
            picks: self
                .picks
                .iter()
                .filter(|p| displayable(p))
                .cloned()
                .collect(),
            exclusions: self
                .exclusions
                .iter()
                .filter(|x| displayable(x))
                .cloned()
                .collect(),
            mode: self.mode,
        }
    }
}

/// The order of the rows that are neither picked nor excluded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// Runs descending, then the newest run, then the tag text (today's order).
    #[default]
    Runs,
    /// The newest run first, then runs descending, then the tag text.
    Newest,
    /// The tag text ascending, byte order.
    Name,
}

impl Sort {
    /// The order `s` goes to: runs, newest, name, runs.
    pub fn next(self) -> Sort {
        match self {
            Sort::Runs => Sort::Newest,
            Sort::Newest => Sort::Name,
            Sort::Name => Sort::Runs,
        }
    }

    /// The word the overlay note gives an order other than runs.
    fn word(self) -> Option<&'static str> {
        match self {
            Sort::Runs => None,
            Sort::Newest => Some("newest"),
            Sort::Name => Some("name"),
        }
    }
}

/// How the table is laid out beyond the query: the sort order and whether the tags used once are hidden. Kept for the session only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shape {
    pub sort: Sort,
    /// `h`: the rows that are neither picked nor excluded and whose RUNS is 1 are hidden.
    pub hide_once: bool,
}

/// The table of a query: the [`View`] and what the overlay note says beyond it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub view: View,
    /// Rows hidden because they are used once (0 with hiding off).
    pub hidden: usize,
    pub shape: Shape,
}

/// Where a row stands: picked rows first, excluded rows second, the others last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Picked,
    Excluded,
    Other,
}

/// [`find_matches`] over the tag and its synonyms: every word of the find is found in the tag or in any one of `synonyms`,
/// ignoring case; a word that starts with `^` must begin the tag or that synonym. With no synonyms it is [`find_matches`].
pub fn find_matches_with(tag: &str, synonyms: &[String], find: &str) -> bool {
    let folded: Vec<String> = synonyms.iter().map(|s| fold(s)).collect();
    Words::new(find).accepts_with(&fold(tag), &folded)
}

/// The synonym a tag passed the find through, when the tag's own text does not pass it and the tag with its synonyms does: the first of
/// `synonyms`, in order, that holds a word the tag lacks. `None` for an empty find, a tag that passes on its own text, or one that does
/// not pass at all.
pub fn matched_by_meaning(tag: &str, synonyms: &[String], find: &str) -> Option<String> {
    let words = Words::new(find);
    let folded_tag = fold(tag);
    let folded: Vec<String> = synonyms.iter().map(|s| fold(s)).collect();
    if words.is_empty() || words.accepts(&folded_tag) || !words.accepts_with(&folded_tag, &folded) {
        return None;
    }
    let missing: Vec<&(bool, String)> = words
        .0
        .iter()
        .filter(|w| !Words::holds(&folded_tag, w))
        .collect();
    synonyms
        .iter()
        .zip(&folded)
        .find(|(_, f)| missing.iter().any(|w| Words::holds(f, w)))
        .map(|(s, _)| s.clone())
}

/// One table row on its way to the sort.
struct Entry {
    group: Group,
    stat: TagStat,
    /// Creation time of the newest run it counts; `None` when there is none or its time cannot be read (the oldest).
    newest: Option<i64>,
}

/// The query as the index reads it.
struct Resolved {
    /// Picks that are held tags.
    ids: Vec<usize>,
    /// Drawable picks that no held run has (shown with no runs so the person can drop them).
    absent: Vec<String>,
    /// Exclusions that are held tags.
    excluded: Vec<usize>,
    /// Drawable exclusions that no held run has (shown with no runs; they change nothing).
    absent_excluded: Vec<String>,
    mode: Mode,
}

impl TagIndex {
    /// Reads the rows. The first listing of a run id is the one that counts.
    pub fn build(rows: &[Held]) -> TagIndex {
        let mut index = TagIndex::default();
        let mut seen: HashSet<&str> = HashSet::with_capacity(rows.len());
        // The verdict on each distinct tag text: its id, or `None` when it cannot be shown.
        let mut verdict: HashMap<&str, Option<usize>> = HashMap::new();
        for held in rows {
            if !seen.insert(held.run_id.as_str()) {
                continue;
            }
            let row = index.rows.len();
            let mut ids: Vec<usize> = Vec::with_capacity(held.tags.len());
            for tag in &held.tags {
                let id = match verdict.get(tag.as_str()) {
                    Some(id) => *id,
                    None => {
                        let id = displayable(tag).then(|| {
                            let id = index.tags.len();
                            index.tags.push(TagInfo {
                                text: tag.clone(),
                                folded: fold(tag),
                                rows: Vec::new(),
                            });
                            index.by_text.insert(tag.clone(), id);
                            id
                        });
                        verdict.insert(tag.as_str(), id);
                        id
                    }
                };
                match id {
                    Some(id) => ids.push(id),
                    None => index.dropped += 1,
                }
            }
            ids.sort_unstable();
            ids.dedup();
            for &id in &ids {
                index.tags[id].rows.push(row);
            }
            if ids.is_empty() {
                index.untagged += 1;
            }
            index.rows.push(RowInfo {
                run_id: held.run_id.clone(),
                created: parse_utc_unix(&held.created_at),
            });
            index.row_tags.push(ids);
        }
        index
    }

    /// How many tags, counted as they stand in the rows read (a tag on three runs is three), were left out because they cannot be shown.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// The query as ids: a tag the table could not show is left out (it filters nothing), a drawable tag no held run has is absent.
    fn resolve(&self, query: &TagQuery) -> Resolved {
        let query = query.drawable();
        let mut out = Resolved {
            ids: Vec::new(),
            absent: Vec::new(),
            excluded: Vec::new(),
            absent_excluded: Vec::new(),
            mode: query.mode,
        };
        for pick in &query.picks {
            match self.by_text.get(pick.as_str()) {
                Some(&id) => out.ids.push(id),
                None => out.absent.push(pick.clone()),
            }
        }
        for tag in &query.exclusions {
            match self.by_text.get(tag.as_str()) {
                Some(&id) => out.excluded.push(id),
                None => out.absent_excluded.push(tag.clone()),
            }
        }
        out
    }

    /// P, the rows that meet the picks, ascending: every row with no pick; in `All` the rows that hold every pick (none when a pick is
    /// absent); in `Any` the rows that hold at least one pick (an absent pick adds none, so only absent picks give none).
    fn picked_rows(&self, q: &Resolved) -> Vec<usize> {
        if q.ids.is_empty() && q.absent.is_empty() {
            return (0..self.rows.len()).collect();
        }
        match q.mode {
            Mode::All => {
                if !q.absent.is_empty() {
                    return Vec::new();
                }
                let Some(&shortest) = q.ids.iter().min_by_key(|&&t| self.tags[t].rows.len()) else {
                    return Vec::new();
                };
                self.tags[shortest]
                    .rows
                    .iter()
                    .copied()
                    .filter(|row| {
                        q.ids
                            .iter()
                            .all(|&t| t == shortest || self.tags[t].rows.binary_search(row).is_ok())
                    })
                    .collect()
            }
            Mode::Any => {
                let mut rows: Vec<usize> = q
                    .ids
                    .iter()
                    .flat_map(|&t| self.tags[t].rows.iter().copied())
                    .collect();
                rows.sort_unstable();
                rows.dedup();
                rows
            }
        }
    }

    /// Whether the row holds one of the excluded tags.
    fn vetoed(&self, row: usize, q: &Resolved) -> bool {
        q.excluded
            .iter()
            .any(|t| self.row_tags[row].binary_search(t).is_ok())
    }

    /// The run ids that hold every picked tag, in row order; all runs with no picks. The query of today's explorer: `All`, no exclusion.
    pub fn matching(&self, picks: &[String]) -> Vec<String> {
        self.matching_query(&TagQuery::picks_only(picks.to_vec()))
    }

    /// The run ids the query keeps, in row order: the runs that meet the picks and hold no exclusion ([`TagQuery::admits`]).
    pub fn matching_query(&self, query: &TagQuery) -> Vec<String> {
        let q = self.resolve(query);
        self.picked_rows(&q)
            .into_iter()
            .filter(|&row| !self.vetoed(row, &q))
            .map(|row| self.rows[row].run_id.clone())
            .collect()
    }

    /// The table for the picks and the find line, with ages counted from `now` (RFC 3339 UTC): the query of today's explorer in today's
    /// order, label-only matching ([`TagIndex::view_with`] with no dictionary).
    pub fn view(&self, picks: &[String], find: &str, now: &str) -> View {
        self.view_with(picks, find, now, &Synonyms::new())
    }

    /// The synonyms of the held tag `id`: the dictionary's entry under its comparison key, folded, or none.
    fn folded_synonyms(&self, id: usize, synonyms: &Synonyms) -> Vec<String> {
        if synonyms.is_empty() {
            return Vec::new();
        }
        synonyms
            .get(&crate::runtag::grammar::key_of(&self.tags[id].text))
            .map(|list| list.iter().map(|s| fold(s)).collect())
            .unwrap_or_default()
    }

    /// [`TagIndex::view`] with the owner's synonym dictionary: the find line accepts a held tag when each word occurs in the
    /// tag or in any one of its synonyms. Only held tags are looked up, so an entry of the dictionary never makes a row.
    pub fn view_with(&self, picks: &[String], find: &str, now: &str, synonyms: &Synonyms) -> View {
        self.table_with(
            &TagQuery::picks_only(picks.to_vec()),
            Shape::default(),
            find,
            now,
            synonyms,
        )
        .view
    }

    /// The table of `query` laid out by `shape`, cut by the find line, with ages counted from `now` (RFC 3339 UTC). P is the runs that meet
    /// the picks, M the runs of P that hold no exclusion (`View::matched`). A tag that is not excluded counts the runs of M that hold it, an
    /// excluded tag the runs of P that hold it (the runs it takes out), and the age of each reads from the runs it counts. Picked and
    /// excluded rows always show (an absent one at 0); another row at 0 is left out, and with `hide_once` another row at 1 is hidden.
    /// `tag_count` and `hidden` are counted before the find, which then cuts only the other rows: a picked or excluded row is never cut by
    /// it. Order: the picked rows, then the excluded rows,
    /// each by runs, newest run and tag text; then the others by `shape.sort`. Label-only matching: [`TagIndex::table_with`] with no
    /// dictionary.
    pub fn table(&self, query: &TagQuery, shape: Shape, find: &str, now: &str) -> Table {
        self.table_with(query, shape, find, now, &Synonyms::new())
    }

    /// [`TagIndex::table`] with the owner's synonym dictionary: the find line keeps a row that is neither picked nor excluded
    /// when each word occurs in the tag or in any one of its synonyms. Only held tags are looked up, so an entry of the dictionary never
    /// makes a row, and with no dictionary it is [`TagIndex::table`].
    pub fn table_with(
        &self,
        query: &TagQuery,
        shape: Shape,
        find: &str,
        now: &str,
        synonyms: &Synonyms,
    ) -> Table {
        let q = self.resolve(query);
        let picked_rows = self.picked_rows(&q);
        let mut group = vec![Group::Other; self.tags.len()];
        for &id in &q.ids {
            group[id] = Group::Picked;
        }
        for &id in &q.excluded {
            group[id] = Group::Excluded;
        }
        let mut counts = vec![0usize; self.tags.len()];
        let mut newest: Vec<Option<usize>> = vec![None; self.tags.len()];
        let mut matched = 0usize;
        for &row in &picked_rows {
            let kept = !self.vetoed(row, &q);
            matched += usize::from(kept);
            let created = self.rows[row].created;
            for &tag in &self.row_tags[row] {
                if !kept && group[tag] != Group::Excluded {
                    continue;
                }
                counts[tag] += 1;
                if newest[tag].is_none_or(|n| self.rows[n].created < created) {
                    newest[tag] = Some(row);
                }
            }
        }
        let now = parse_utc_unix(now);
        let words = Words::new(find);

        let mut entries: Vec<Entry> = Vec::new();
        let (mut tag_count, mut hidden) = (0usize, 0usize);
        for (id, info) in self.tags.iter().enumerate() {
            if group[id] == Group::Other {
                if counts[id] == 0 {
                    continue;
                }
                if shape.hide_once && counts[id] == 1 {
                    hidden += 1;
                    continue;
                }
            }
            tag_count += 1;
            // The find cuts only the unsigned rows: a picked or excluded tag is never cut by it (today's rule). A row passes on its own
            // text or through its synonyms.
            if group[id] == Group::Other
                && !words.accepts(&info.folded)
                && !words.accepts_with(&info.folded, &self.folded_synonyms(id, synonyms))
            {
                continue;
            }
            let newest_row = newest[id].map(|row| &self.rows[row]);
            entries.push(Entry {
                group: group[id],
                stat: TagStat {
                    tag: info.text.clone(),
                    runs: counts[id],
                    last: newest_row.map_or_else(String::new, |r| age(now, r.created)),
                },
                newest: newest_row.and_then(|r| r.created),
            });
        }
        let absent = q
            .absent
            .iter()
            .map(|t| (Group::Picked, t))
            .chain(q.absent_excluded.iter().map(|t| (Group::Excluded, t)));
        for (g, tag) in absent {
            tag_count += 1;
            entries.push(Entry {
                group: g,
                stat: TagStat {
                    tag: tag.clone(),
                    runs: 0,
                    last: String::new(),
                },
                newest: None,
            });
        }
        entries.sort_by(|a, b| {
            let by_runs = || {
                b.stat
                    .runs
                    .cmp(&a.stat.runs)
                    .then(b.newest.cmp(&a.newest))
                    .then_with(|| a.stat.tag.cmp(&b.stat.tag))
            };
            a.group
                .cmp(&b.group)
                .then_with(|| match (a.group, shape.sort) {
                    (Group::Picked | Group::Excluded, _) | (Group::Other, Sort::Runs) => by_runs(),
                    (Group::Other, Sort::Newest) => b
                        .newest
                        .cmp(&a.newest)
                        .then(b.stat.runs.cmp(&a.stat.runs))
                        .then_with(|| a.stat.tag.cmp(&b.stat.tag)),
                    (Group::Other, Sort::Name) => a.stat.tag.as_bytes().cmp(b.stat.tag.as_bytes()),
                })
        });
        Table {
            view: View {
                rows: entries.into_iter().map(|e| e.stat).collect(),
                matched,
                held: self.rows.len(),
                tag_count,
                untagged: self.untagged,
            },
            hidden,
            shape,
        }
    }
}

/// The age of a run created at `created` seen at `now`, in the one unit that fits in five columns: `59s`, `5m`, `3h`, `2d` (up to 13
/// days), `2w` (up to `99w`), then years (`2y`, rounded, at most `9999y`). A time in the future is `0s`; a time that cannot be read is `-`.
pub fn age_text(now: &str, created: &str) -> String {
    age(parse_utc_unix(now), parse_utc_unix(created))
}

fn age(now: Option<i64>, created: Option<i64>) -> String {
    let (Some(now), Some(created)) = (now, created) else {
        return "-".to_string();
    };
    let s = now.saturating_sub(created).max(0);
    match s {
        0..=59 => format!("{s}s"),
        60..=3_599 => format!("{}m", s / 60),
        3_600..=86_399 => format!("{}h", s / 3_600),
        86_400..=1_209_599 => format!("{}d", s / 86_400),
        1_209_600..=60_479_999 => format!("{}w", s / 604_800),
        // The mean Gregorian year. Two timestamps can be 10,000 years apart; five columns hold `9999y`.
        _ => format!("{}y", ((s + 15_778_476) / 31_556_952).min(9_999)),
    }
}

/// The ids of the held runs that hold `tag`, in row order, each run once: the runs a "remove everywhere" edit names.
pub fn remove_plan(tag: &str, rows: &[Held]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    rows.iter()
        .filter(|r| seen.insert(r.run_id.as_str()))
        .filter(|r| r.tags.iter().any(|t| t == tag))
        .map(|r| r.run_id.clone())
        .collect()
}

/// `ids` in order, cut into batches of at most `n` (the edit route takes 40 runs at a time); a size of 0 is 1.
pub fn batches(ids: &[String], n: usize) -> Vec<Vec<String>> {
    ids.chunks(n.max(1)).map(<[String]>::to_vec).collect()
}

/// The line under the table, in the style of the Runs summary: `212 runs · 41 tags · 30 have no tags` with no picks,
/// `12 of 212 runs match +project:billing-export · 10 tags` with picks, `no run matches +tech:go (212 runs)` when none does. A pick
/// the table could not show is left out of the line, as it is left out of the table.
pub fn note_text(view: &View, picks: &[String]) -> String {
    counts_note(view, &TagQuery::picks_only(picks.to_vec()))
}

/// The overlay's note for a table: the counts with the query written as the Runs summary writes it
/// (`15 of 212 runs match (any of +a +b) -c · 10 tags`, `no run matches -c (212 runs)`), then ` · any` when the mode is `Any` and the
/// query words do not show it (fewer than two picks), ` · by newest` or ` · by name` for a sort order other than runs, and
/// ` · N used once hidden` while hiding is on.
pub fn query_note(table: &Table, query: &TagQuery) -> String {
    let mut note = counts_note(&table.view, query);
    if query.mode() == Mode::Any && query.drawable().picks.len() < 2 {
        note.push_str(" \u{b7} any");
    }
    if let Some(word) = table.shape.sort.word() {
        note.push_str(&format!(" \u{b7} by {word}"));
    }
    if table.shape.hide_once {
        note.push_str(&format!(" \u{b7} {} used once hidden", table.hidden));
    }
    note
}

fn counts_note(view: &View, query: &TagQuery) -> String {
    let plural = |n: usize, one: &'static str, many: &'static str| if n == 1 { one } else { many };
    let runs = plural(view.held, "run", "runs");
    let tags = plural(view.tag_count, "tag", "tags");
    // The query the table read: each tag once, and only those it could show.
    let query = query.drawable();
    if query.is_empty() {
        let mut note = format!("{} {runs} \u{b7} {} {tags}", view.held, view.tag_count);
        if view.untagged > 0 {
            note.push_str(&format!(
                " \u{b7} {} {} no tags",
                view.untagged,
                plural(view.untagged, "has", "have")
            ));
        }
        return note;
    }
    let named = query.words(str::to_string);
    if view.matched == 0 {
        return format!("no run matches {named} ({} {runs})", view.held);
    }
    format!(
        "{} of {} {runs} match {named} \u{b7} {} {tags}",
        view.matched, view.held, view.tag_count
    )
}
