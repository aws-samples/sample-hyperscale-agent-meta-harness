//! Issues 894, 21 and 1290: worker-api keeps a turn's sums of tokens by model and size (`usageByModel`) on the Turn item, from the heartbeats of
//! an open turn and from its turn-complete. A heartbeat never writes over what the turn's end stored, sums out of bounds are left out with a
//! line in the log, and the output that goes into the state of the run does not carry them.
#![allow(clippy::unwrap_used)]

use crate::i309_support::Fake;
use harness_protocol::api::internal::ProcessCredentials;
use harness_protocol::common::{ModelUsage, Usage};
use serde_json::{Value, json};
use std::sync::Mutex;
use worker_api::aws::DynamoStore;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, Store, TokenContext,
    handle_logged,
};

const RUN: &str = "01M9F0000000000000000000R5";
const ROLE: &str = "hamh-live-harness-worker-session";

struct NoMint;
impl Minter for NoMint {
    async fn mint(&self, _: &MintPlan) -> Result<ProcessCredentials, MintError> {
        Err(MintError("unused".into()))
    }
}

#[derive(Default)]
struct Done(Mutex<Vec<String>>);
impl Callbacks for Done {
    async fn turn_done(&self, _: &str, _: &TokenContext, out: &str) -> Result<(), CallbackError> {
        self.0.lock().unwrap().push(out.into());
        Ok(())
    }
    async fn turn_alive(&self, _: &str, _: &TokenContext) -> Result<(), CallbackError> {
        Ok(())
    }
}

struct World {
    fake: Fake,
    deps: Deps<DynamoStore, NoMint, Done>,
}

impl World {
    fn new() -> Self {
        let fake = Fake::new();
        for (sk, more) in [
            (
                "AGENT#direct",
                json!({"generation": {"N": "1"}, "sessionGeneration": {"N": "1"}, "attempt": {"N": "1"}, "taskId": {"S": "direct"},
                "runtimeArn": {"S": "a"}, "runtimeSessionId": {"S": "s1"}, "engine": {"S": "cline"}, "engineVersion": {"S": "1"},
                "transport": {"S": "acp"}, "modelId": {"S": "m"}, "pool": {"S": "direct"}, "status": {"S": "running"}}),
            ),
            (
                "TURN#direct#000001",
                json!({"n": {"N": "1"}, "taskTokenCiphertext": {"S": "ct"}, "startedAt": {"S": "2026-12-30T00:00:00Z"},
                "rulesDigest": {"S": ""}}),
            ),
            ("GOAL#root", json!({"status": {"S": "active"}})),
        ] {
            let mut item = more;
            item["PK"] = json!({"S": format!("RUN#{RUN}")});
            item["SK"] = json!({"S": sk});
            item["runId"] = json!({"S": RUN});
            item["agentId"] = json!({"S": "direct"});
            item["version"] = json!({"N": "1"});
            fake.put(item);
        }
        let deps = Deps {
            store: DynamoStore {
                client: fake.client(),
                table: "t".into(),
            },
            minter: NoMint,
            callbacks: Done::default(),
            role_name: ROLE.into(),
            bucket: "b".into(),
        };
        World { fake, deps }
    }

    async fn post(&self, op: &str, mut body: Value, sums: Value) -> (u16, Vec<String>) {
        body["runId"] = json!(RUN);
        body["agentId"] = json!("direct");
        body["turn"] = json!(1);
        body["usageByModel"] = sums;
        let req = InternalRequest {
            method: "POST".into(),
            path: format!("/internal/{op}"),
            caller_arn: Some(format!(
                "arn:aws:sts::111122223333:assumed-role/{ROLE}/{RUN}.direct"
            )),
            completion_key: None,
            body: body.to_string(),
        };
        let (resp, log) = handle_logged(req, &self.deps).await;
        (resp.status, log)
    }

    /// The stored sums as (model, size, input tokens).
    fn stored(&self) -> Vec<(String, String, String)> {
        let turn = self
            .fake
            .get(&format!("RUN#{RUN}"), "TURN#direct#000001")
            .unwrap();
        let list = turn
            .get("usageByModel")
            .and_then(|v| v["L"].as_array().cloned());
        let text = |v: &Value| v.as_str().unwrap().to_string();
        list.unwrap_or_default()
            .iter()
            .map(|s| {
                let m = &s["M"];
                (
                    text(&m["modelId"]["S"]),
                    text(&m["size"]["S"]),
                    text(&m["usage"]["M"]["inputTokens"]["N"]),
                )
            })
            .collect()
    }
}

fn usage(input: u64) -> Value {
    json!({"inputTokens": input, "outputTokens": 1, "cacheReadInputTokens": 0, "cacheWriteInputTokens": 0})
}

fn sum(model: &str, size: &str, input: u64) -> Value {
    json!({"modelId": model, "size": size, "usage": usage(input)})
}

fn row(model: &str, size: &str, input: &str) -> (String, String, String) {
    (model.into(), size.into(), input.into())
}

#[tokio::test]
async fn i894_the_sums_of_a_beat_and_of_the_end_are_on_the_turn_item() {
    let w = World::new();
    let (status, log) = w
        .post(
            "heartbeat",
            json!({"usage": usage(5)}),
            json!([sum("a", "short", 5)]),
        )
        .await;
    assert_eq!(status, 200, "{log:?}");
    assert_eq!(w.stored(), [row("a", "short", "5")], "{log:?}");
    let end = json!([sum("a", "long", 7), sum("b", "unsplit", 9)]);
    let done = json!({"finishReason": "end_turn", "outcome": "completed", "usage": usage(16)});
    let (status, log) = w.post("turn-complete", done, end).await;
    assert_eq!(status, 200, "{log:?}");
    let stored = [row("a", "long", "7"), row("b", "unsplit", "9")];
    assert_eq!(w.stored(), stored, "{log:?}");
    let out = w.deps.callbacks.0.lock().unwrap().join("");
    assert!(
        out.contains("\"usage\"") && !out.contains("usageByModel"),
        "{out}"
    );
    // A beat that arrives after the end writes nothing over it.
    w.post(
        "heartbeat",
        json!({"usage": usage(5)}),
        json!([sum("a", "short", 5)]),
    )
    .await;
    assert_eq!(w.stored(), stored);
}

#[tokio::test]
async fn i894_sums_out_of_bounds_are_left_out_and_the_turn_ends() {
    for sums in [
        json!(vec![sum("a", "short", 1); 200]),
        json!([sum(&"m".repeat(3000), "short", 1)]),
    ] {
        let w = World::new();
        let done = json!({"finishReason": "end_turn", "outcome": "completed", "usage": usage(1)});
        let (status, log) = w.post("turn-complete", done, sums).await;
        assert_eq!(status, 200, "{log:?}");
        assert!(w.stored().is_empty());
        assert!(log.iter().any(|l| l.contains("usage by model")), "{log:?}");
    }
}

/// Two beats of one session that land in the wrong order: the later figure and its sums stay.
#[tokio::test]
async fn i894_a_beat_that_lands_late_lowers_neither_the_figure_nor_its_sums() {
    let w = World::new();
    for n in [9, 5] {
        let (status, log) = w
            .post(
                "heartbeat",
                json!({"usage": usage(n)}),
                json!([sum("a", "short", n)]),
            )
            .await;
        assert_eq!((status, log.len()), (200, 0), "{log:?}");
    }
    let turn = w
        .fake
        .get(&format!("RUN#{RUN}"), "TURN#direct#000001")
        .unwrap();
    assert_eq!(turn["liveUsage"]["M"]["inputTokens"]["N"], "9");
    assert_eq!(w.stored(), [row("a", "short", "9")]);
}

/// The figure of a beat and its sums are two writes. The sums of an older beat that land between the two do not replace the newer ones.
#[tokio::test]
async fn i894_the_sums_of_a_beat_hold_before_its_figure_is_stored() {
    let w = World::new();
    for n in [9, 5] {
        let figure: Usage = serde_json::from_value(usage(n)).unwrap();
        let sums: Vec<ModelUsage> = serde_json::from_value(json!([sum("a", "short", n)])).unwrap();
        w.deps
            .store
            .record_usage_by_model(RUN, "direct", 1, &sums, Some(&figure))
            .await
            .unwrap();
    }
    assert_eq!(w.stored(), [row("a", "short", "9")]);
}
