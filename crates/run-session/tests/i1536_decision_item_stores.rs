//! Issue 1536: the decision records a run raised, written by worker-api's store and read by control-api's store, both the AWS adapters over
//! the one in-memory stand-in of DynamoDB (no network). A key or a member that changes on one side alone fails here. run-session's tests
//! reach both crates.
#![allow(clippy::unwrap_used)]

use crate::i309_support::{Fake, Hook, error};
use control_api::handler::{Store as _, StoreError};
use harness_protocol::decisions::{DecisionsItem, bounded};
use serde_json::json;
use worker_api::handler::Store as _;

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const TABLE: &str = "hamh-direct-harness";

fn reader(fake: &Fake) -> control_api::aws::DynamoStore {
    control_api::aws::DynamoStore {
        client: fake.client(),
        table: TABLE.into(),
    }
}

/// The table after worker-api stored one set of the run, and that set.
async fn written() -> (Fake, DecisionsItem) {
    let fake = Fake::new();
    let item = DecisionsItem {
        run_id: RUN.into(),
        agent_id: harness_protocol::direct::DIRECT_AGENT_ID.into(),
        event_id: "01K5ZQ4T8M3N6P7R9S0V1W2X3Z".into(),
        records: bounded(vec![(
            ".ham/decisions/market.md".into(),
            b"Question: Which market first?\nPick: a\n".to_vec(),
        )]),
    };
    let writer = worker_api::aws::DynamoStore {
        client: fake.client(),
        table: TABLE.into(),
    };
    writer.put_decisions(&item).await.unwrap();
    (fake, item)
}

#[tokio::test]
async fn i1536_the_service_reads_the_item_as_the_worker_wrote_it_with_one_get_item() {
    let (fake, item) = written().await;
    assert_eq!(reader(&fake).decisions_of(RUN).await, Ok(Some(item)));
    let (op, body) = fake.log().pop().unwrap();
    assert_eq!(op, "GetItem");
    assert_eq!(body["TableName"], TABLE);
    assert_eq!(body["ConsistentRead"], true);
    assert_eq!(fake.ops(), ["UpdateItem", "GetItem"]);
    let other = reader(&fake)
        .decisions_of("01K5ZQ4T8M3N6P7R9S0V1W2X3B")
        .await;
    assert_eq!(other, Ok(None), "a run that raised none");
}

/// A member that a later version adds is skipped; an item this version cannot read, and a read the service refuses, are errors and never
/// "no decisions".
#[tokio::test]
async fn i1536_an_item_that_cannot_be_read_is_an_error_and_a_later_member_is_skipped() {
    let (fake, item) = written().await;
    let mut later = fake.partition(&format!("RUN#{RUN}")).pop().unwrap();
    later.insert("later".into(), json!({"S": "x"}));
    fake.put(json!(later));
    assert_eq!(reader(&fake).decisions_of(RUN).await, Ok(Some(item)));
    later.insert("records".into(), json!({"S": "another form"}));
    fake.put(json!(later));
    let got = reader(&fake).decisions_of(RUN).await;
    assert!(matches!(got, Err(StoreError::Unavailable(_))), "{got:?}");
    fake.hook(|_, _, _| {
        let (status, body) = error("ProvisionedThroughputExceededException", "slow down");
        Hook::Answer(status, body)
    });
    let got = reader(&fake).decisions_of(RUN).await;
    let Err(StoreError::Unavailable(why)) = got else {
        panic!("{got:?}");
    };
    assert!(
        why.contains("ProvisionedThroughputExceededException"),
        "{why}"
    );
}
