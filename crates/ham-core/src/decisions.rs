//! The answer of `GET /v1/decisions` as this release's stage writes it and `ham decisions` reads it (issue 1536): the protocol's
//! [`DecisionsResponse`] with two members beside it that an older client skips and an older stage leaves out.

use harness_protocol::decisions::DecisionsResponse;
use serde::{Deserialize, Serialize};

/// `rows.partial` says that runs are missing from this answer, for any reason; the two members say which.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsAnswer {
    #[serde(flatten)]
    pub rows: DecisionsResponse,
    /// Older runs are left: the same call with this `nextToken` reads them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
    /// The records of a run of this answer could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runs_unread: bool,
}
