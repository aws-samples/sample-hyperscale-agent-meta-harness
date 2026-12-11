//! The search of the open box over several backends (issue 1271): pure, no `App` and no ratatui type. Each backend answers `GET /v1/search` for
//! its own runs; [`merge`] puts the hits of every backend that answered in one list, newest run first (by the second of `createdAt`, then the
//! run id, as the Runs list merges its rows), each hit with the backend it came from, and gives one note line for each backend that did not
//! answer (`spare: not searched: <why>`) and one line that names the backends whose search stopped at its time limit. A backend that failed
//! hides no hit of another. [`MergedSearch::continued`] gives, for each backend that has more, the query that goes on from its own `next`.
//! A client with one backend never comes here: its box lays the one answer as it always did.

use ham_core::backends::{Page, merge_all};
use ham_core::runsearch::{SearchHit, SearchQuery, SearchResponse};

/// What one backend gave a search: its answer, or the words of its failure.
pub type BackendAnswer = (String, Result<SearchResponse, String>);

/// One hit with the backend it came from (`None` for a client with one backend).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub backend: Option<String>,
    pub hit: SearchHit,
}

/// The hits of every backend and the lines about the ones that did not search everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergedSearch {
    /// Newest run first, across the backends.
    pub hits: Vec<Found>,
    /// One line for each backend that did not answer, in the order of the backends, then one line for the backends that stopped at their time
    /// limit, when any did.
    pub notes: Vec<String>,
    /// The backends whose answer says more runs remain, each with its `next`.
    pub more: Vec<(String, String)>,
}

/// The note of a backend whose search did not answer.
pub fn not_searched(alias: &str, why: &str) -> String {
    format!("{alias}: not searched: {why}")
}

/// The note of the backends whose search stopped at its time limit.
pub fn stopped_at_limit(aliases: &[String]) -> String {
    format!(
        "the search stopped at its time limit on {}: older runs there were not searched",
        aliases.join(", ")
    )
}

/// Merges the answers of the backends, given in the order of the backends.
pub fn merge(answers: Vec<BackendAnswer>) -> MergedSearch {
    let mut pages: Vec<Page<SearchHit>> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut stopped: Vec<String> = Vec::new();
    let mut more: Vec<(String, String)> = Vec::new();
    for (alias, result) in answers {
        match result {
            Ok(r) => {
                if r.partial {
                    stopped.push(alias.clone());
                }
                if let Some(next) = r.next.filter(|_| r.more) {
                    more.push((alias.clone(), next));
                }
                pages.push(Page {
                    alias,
                    rows: r
                        .hits
                        .into_iter()
                        .map(|h| (h.created_at.clone(), h.run_id.clone(), h))
                        .collect(),
                    more: r.more,
                });
            }
            Err(why) => notes.push(not_searched(&alias, &why)),
        }
    }
    if !stopped.is_empty() {
        notes.push(stopped_at_limit(&stopped));
    }
    MergedSearch {
        hits: merge_all(pages)
            .into_iter()
            .map(|m| Found {
                backend: Some(m.backend),
                hit: m.payload,
            })
            .collect(),
        notes,
        more,
    }
}

impl MergedSearch {
    /// The query that goes on from each backend's own `next`, for each backend that has more: `query` with its `after` set.
    pub fn continued(&self, query: &SearchQuery) -> Vec<(String, SearchQuery)> {
        self.more
            .iter()
            .map(|(alias, next)| {
                (
                    alias.clone(),
                    SearchQuery {
                        after: Some(next.clone()),
                        ..query.clone()
                    },
                )
            })
            .collect()
    }
}
