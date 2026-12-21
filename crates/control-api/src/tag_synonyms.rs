//! The tag synonyms of the caller: `GET /v1/tags/synonyms`, and the asynchronous request
//! for synonyms after a tag edit.
//!
//! **The route.** One `Query` of the caller's own partition (`OWNER#<sha256 of the authenticated caller>`) whose sort key begins with
//! `TSYN#` (`ham_core::runtag::dynamo::synonyms_query`), the tag and its list projected. A page is DynamoDB's own 1 MB page (no `Limit`
//! is chosen); the answer is `{"synonyms": {"<tag>": ["...", ...]}, "nextToken": "..."}` (`ham_core::runtag::wire::TagSynonymsResponse`),
//! with no `nextToken` on the last page. The token is `base64url(JSON {o, k})`: the partition of the caller it was issued to
//! (`OWNER#<sha256 of the ARN>`, so the token is short whatever the ARN and holds no ARN) and the page's last sort key; a token of another
//! caller, or one whose key is not a `TSYN#` key, is refused with 400, so a token can never move a read out of the caller's own dictionary. The route reads no
//! purpose setting: it serves the items that are stored, so a stage that never stored any (no smoke record of the purpose) answers an empty
//! map, and a stage whose purpose was switched off later still serves what it stored before. These are `ham-core` types like the tag edit route's: no protocol member changes.
//!
//! **The request.** After a tag edit has been planned and written (`crate::tags::edit`), the route sends one asynchronous invoke
//! (`InvocationType` `Event`) of the run-session function with the op `tag-synonyms` and the ids of the runs whose edit added at least one
//! tag ([`Execution::request_tag_synonyms`]); run-session reads each run under its own owner. A failure of the invoke is logged with fixed
//! words and never changes the edit's answer. A stage whose function has no `RUN_SESSION_FUNCTION` sends nothing.

use crate::handler::{Blobs, Deps, Execution, Reply, Store, StoreError, V1Request, error, json};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ham_core::run_index::owner_pk;
use ham_core::runtag::dynamo::SYNONYMS_PREFIX;
use ham_core::runtag::wire::TagSynonymsResponse;
use serde::{Deserialize, Serialize};

/// One page of the caller's synonym items as the store read it: each tag with its phrases, and the token of the next page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SynonymPage {
    pub entries: Vec<(String, Vec<String>)>,
    pub next_token: Option<String>,
}

/// The longest token the route reads.
pub const MAX_TOKEN_CHARS: usize = 1024;

#[derive(Serialize, Deserialize)]
struct Token {
    /// The partition of the caller the token was issued to (`ham_core::run_index::owner_pk`).
    o: String,
    /// The sort key of the page's last item.
    k: String,
}

/// The token of the page that ends at the sort key `last_sk`, for `caller`: its partition and the key, so it stays far below
/// [`MAX_TOKEN_CHARS`] for every caller.
pub fn encode_token(caller: &str, last_sk: &str) -> String {
    let token = Token {
        o: owner_pk(caller),
        k: last_sk.to_string(),
    };
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(&token).unwrap_or_default())
}

/// The partition and the sort key a token names, when it was issued to `caller` and names a `TSYN#` key of the dictionary; anything else
/// is [`StoreError::BadCursor`].
pub fn decode_token(caller: &str, token: &str) -> Result<(String, String), StoreError> {
    if token.is_empty() || token.len() > MAX_TOKEN_CHARS {
        return Err(StoreError::BadCursor);
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| StoreError::BadCursor)?;
    let t: Token = serde_json::from_slice(&bytes).map_err(|_| StoreError::BadCursor)?;
    let hex = t.k.strip_prefix(SYNONYMS_PREFIX).unwrap_or_default();
    let key_ok = hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit());
    if t.o != owner_pk(caller) || !key_ok {
        return Err(StoreError::BadCursor);
    }
    Ok((t.o, t.k))
}

/// `GET /v1/tags/synonyms`: one page of the caller's own dictionary.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let token = req.query.get("nextToken").map(String::as_str);
    match deps.store.list_tag_synonyms(caller, token).await {
        Ok(page) => json(
            200,
            &TagSynonymsResponse {
                synonyms: page.entries.into_iter().collect(),
                next_token: page.next_token,
            },
        ),
        Err(StoreError::BadCursor) => error(400, "bad-request", "nextToken is not valid"),
        Err(e) => crate::handler::unavailable(&e, "retry"),
    }
}

/// The payload of the asynchronous invoke: the op `tag-synonyms` of run-session and the run ids.
pub fn request_payload(run_ids: &[String]) -> serde_json::Value {
    serde_json::json!({"op": "tag-synonyms", "runIds": run_ids})
}
