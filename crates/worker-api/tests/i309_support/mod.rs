//! Issue 309: an in-memory stand-in of DynamoDB behind the SDK's test HTTP client (no network), for the tests of the event append point and
//! the event reader. It speaks the JSON 1.0 protocol the SDK sends (`x-amz-target: DynamoDB_20120810.<Operation>`) and keeps one table.
//!
//! It refuses what DynamoDB refuses for the calls these tests make (the API reference of TransactWriteItems and the developer guide's item
//! sizes): a transaction of more than 100 actions, of more than 4 MB of items or with two actions on one item; an item over 400 KB; a
//! Query `Limit` of 0; an expression it cannot read. A cancelled transaction answers `TransactionCanceledException` with one reason per
//! action, `None` for an action that did not fail, as the service does.
//!
//! A test can hook every request ([`Fake::hook`]): answer it in place of the table, change the table first (another writer that appends
//! first), or apply it and lose the answer (a network fault after the commit).
#![allow(clippy::unwrap_used, dead_code)] // test support: unwraps by design; each test program uses part of it

mod expr;
mod table;

use aws_smithy_http_client::test_util::infallible_client_fn;
use aws_smithy_types::body::SdkBody;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// One stored item, in the service's attribute-value JSON form (`{"S": "..."}`, `{"N": "1"}`, ...).
pub type Item = Map<String, Value>;

/// What a hook does with one request.
pub enum Hook {
    /// Apply it to the table as the service would.
    Pass,
    /// Answer this instead; the table is not changed.
    Answer(u16, Value),
    /// Apply it, then answer 500 (the answer is lost after the commit).
    LoseAnswer,
}

type HookFn = dyn FnMut(&str, &Value, &mut Table) -> Hook + Send;

/// The table: items by (PK, SK), sorted as the service sorts a string sort key (by UTF-8 bytes).
#[derive(Default)]
pub struct Table {
    pub items: BTreeMap<(String, String), Item>,
}

#[derive(Default)]
struct State {
    table: Table,
    hook: Option<Box<HookFn>>,
    log: Vec<(String, Value)>,
}

/// The stand-in. Clones share one table.
#[derive(Clone, Default)]
pub struct Fake {
    state: Arc<Mutex<State>>,
}

pub fn s_of(v: Option<&Value>) -> Option<String> {
    v.and_then(|v| v.get("S"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub fn n_of(v: Option<&Value>) -> Option<u64> {
    v.and_then(|v| v.get("N"))
        .and_then(Value::as_str)
        .and_then(|n| n.parse().ok())
}

pub fn key_of(item: &Item) -> (String, String) {
    (
        s_of(item.get("PK")).unwrap_or_default(),
        s_of(item.get("SK")).unwrap_or_default(),
    )
}

pub fn error(kind: &str, message: &str) -> (u16, Value) {
    (
        400,
        json!({"__type": format!("com.amazonaws.dynamodb.v20120810#{kind}"), "message": message}),
    )
}

impl Fake {
    pub fn new() -> Self {
        Self::default()
    }

    /// An SDK client whose every request this stand-in answers, with the SDK's retries off.
    pub fn client(&self) -> aws_sdk_dynamodb::Client {
        let fake = self.clone();
        let http = infallible_client_fn(move |req: http::Request<SdkBody>| {
            let op = req
                .headers()
                .get("x-amz-target")
                .and_then(|v| v.to_str().ok())
                .and_then(|t| t.strip_prefix("DynamoDB_20120810."))
                .unwrap_or_default()
                .to_string();
            let body: Value = serde_json::from_slice(req.body().bytes().unwrap_or_default())
                .unwrap_or(Value::Null);
            let (status, out) = fake.serve(&op, &body);
            http::Response::builder()
                .status(status)
                .header("content-type", "application/x-amz-json-1.0")
                .body(out.to_string())
                .unwrap()
        });
        let conf = aws_sdk_dynamodb::Config::builder()
            .behavior_version_latest()
            .region(aws_sdk_dynamodb::config::Region::new("us-west-2"))
            .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
            .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
            .http_client(http)
            .build();
        aws_sdk_dynamodb::Client::from_conf(conf)
    }

    /// Sets the hook every later request goes through.
    pub fn hook(&self, f: impl FnMut(&str, &Value, &mut Table) -> Hook + Send + 'static) {
        self.state.lock().unwrap().hook = Some(Box::new(f));
    }

    pub fn clear_hook(&self) {
        self.state.lock().unwrap().hook = None;
    }

    /// Every request so far: its operation and body.
    pub fn log(&self) -> Vec<(String, Value)> {
        self.state.lock().unwrap().log.clone()
    }

    /// The operations of the requests so far.
    pub fn ops(&self) -> Vec<String> {
        self.log().into_iter().map(|(op, _)| op).collect()
    }

    pub fn put(&self, item: Value) {
        let item = item.as_object().cloned().unwrap();
        self.state
            .lock()
            .unwrap()
            .table
            .items
            .insert(key_of(&item), item);
    }

    pub fn get(&self, pk: &str, sk: &str) -> Option<Item> {
        self.state
            .lock()
            .unwrap()
            .table
            .items
            .get(&(pk.to_string(), sk.to_string()))
            .cloned()
    }

    /// The items of one partition in sort-key order.
    pub fn partition(&self, pk: &str) -> Vec<Item> {
        let st = self.state.lock().unwrap();
        st.table
            .items
            .iter()
            .filter(|((p, _), _)| p == pk)
            .map(|(_, i)| i.clone())
            .collect()
    }

    /// The events of a partition (sort keys that do not start with `#`) as (id, SEQ), in sort-key order.
    pub fn events(&self, pk: &str) -> Vec<(String, Option<u64>)> {
        self.partition(pk)
            .iter()
            .map(|i| (key_of(i).1, n_of(i.get("SEQ"))))
            .filter(|(sk, _)| !sk.starts_with('#'))
            .collect()
    }

    fn serve(&self, op: &str, body: &Value) -> (u16, Value) {
        let mut st = self.state.lock().unwrap();
        st.log.push((op.to_string(), body.clone()));
        let mut lose = false;
        if let Some(mut hook) = st.hook.take() {
            let decided = hook(op, body, &mut st.table);
            st.hook = Some(hook);
            match decided {
                Hook::Pass => {}
                Hook::Answer(status, out) => return (status, out),
                Hook::LoseAnswer => lose = true,
            }
        }
        let out = st.table.apply(op, body);
        if lose && out.0 == 200 {
            return (
                500,
                json!({"__type": "InternalServerError", "message": "the answer was lost"}),
            );
        }
        out
    }
}
