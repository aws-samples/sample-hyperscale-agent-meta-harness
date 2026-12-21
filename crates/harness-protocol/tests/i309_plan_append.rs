//! Issue 309: the pure helpers of the one append point of an event shard. `plan_append` gives each event a per-shard sequence number from
//! the shard head, drops what is stored already, re-mints an event whose id is below the shard's newest stored id, and splits the work into
//! transactions within the documented TransactWriteItems limits (100 actions and 4 MB).

use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::store::append::{
    HEAD_BYTES_MAX, MINT_POINTER_BYTES_MAX, Offer, Reserve, ShardHead, TRANSACT_MAX_ACTIONS,
    TRANSACT_MAX_BYTES, event_item_bytes, mint_after, plan_append,
};
use harness_protocol::store::{EventItem, keys};

/// A canonical ULID at millisecond `ms` with random part `r`.
fn ulid(ms: u64, r: u128) -> String {
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let v = (u128::from(ms) << 80) | (r & ((1u128 << 80) - 1));
    (0..26)
        .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
        .collect()
}

const MS: u64 = 1_790_000_000_000;

fn offer(id: &str) -> Offer {
    Offer {
        id: id.into(),
        bytes: 200,
        stored: false,
    }
}

fn head(seq: u64, last: &str) -> ShardHead {
    ShardHead {
        seq,
        last: Some(last.into()),
        base: None,
        exists: true,
    }
}

#[test]
fn i309_the_head_and_pointer_keys_sort_below_every_event_id() {
    assert_eq!(keys::EVENT_HEAD_SK, "#HEAD");
    assert_eq!(keys::event_mint_sk("01ABC"), "#MINT#01ABC");
    assert_eq!(keys::EVENT_SK_FLOOR, "0");
    let id = ulid(0, 0);
    assert!(keys::EVENT_HEAD_SK < keys::EVENT_SK_FLOOR);
    assert!(keys::event_mint_sk(&ulid(MS, 7)).as_str() < keys::EVENT_SK_FLOOR);
    assert!(keys::EVENT_SK_FLOOR <= id.as_str());
}

#[test]
fn i309_sequence_numbers_follow_the_head_and_start_at_1_without_one() {
    let ids: Vec<String> = (1..=3).map(|i| ulid(MS, i)).collect();
    // Offered out of order: the plan sorts by id.
    let offers = vec![offer(&ids[2]), offer(&ids[0]), offer(&ids[1])];
    let plan = plan_append(&ShardHead::default(), &offers, MS, Reserve::default());
    assert_eq!(plan.chunks.len(), 1);
    let c = &plan.chunks[0];
    assert_eq!(c.expect_seq, None, "the first append creates the head");
    assert_eq!(c.seq, 3);
    assert_eq!(c.last, ids[2]);
    let got: Vec<(String, u64, usize)> = c
        .events
        .iter()
        .map(|p| (p.id.clone(), p.seq, p.index))
        .collect();
    assert_eq!(
        got,
        vec![
            (ids[0].clone(), 1, 1),
            (ids[1].clone(), 2, 2),
            (ids[2].clone(), 3, 0)
        ]
    );
    let next: Vec<String> = (4..=5).map(|i| ulid(MS, i)).collect();
    let plan = plan_append(
        &head(3, &ids[2]),
        &[offer(&next[0]), offer(&next[1])],
        MS,
        Reserve::default(),
    );
    let c = &plan.chunks[0];
    assert_eq!(c.expect_seq, Some(3));
    assert_eq!(
        c.events.iter().map(|p| p.seq).collect::<Vec<_>>(),
        vec![4, 5]
    );
    assert_eq!(c.seq, 5);
}

#[test]
fn i309_duplicates_are_dropped_and_new_and_behind_events_are_sorted_out() {
    let last = ulid(MS, 100);
    let stored = ulid(MS, 50);
    let behind = ulid(MS, 60);
    let new = ulid(MS, 200);
    let offers = vec![
        Offer {
            stored: true,
            ..offer(&stored)
        },
        offer(&new),
        offer(&behind),
        offer(&new),
    ];
    let plan = plan_append(&head(10, &last), &offers, MS, Reserve::default());
    assert_eq!(plan.stored, vec![0], "the stored copy wins");
    assert_eq!(
        plan.repeated,
        vec![3],
        "the second copy of an id in the batch"
    );
    assert_eq!(plan.behind, vec![2]);
    assert!(
        !plan.refuses(),
        "a batch with a stored event is not refused"
    );
    let events = &plan.chunks[0].events;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].id, new);
    assert_eq!(events[0].minted_from, None);
    assert_eq!(events[0].seq, 11);
    // The behind event is re-minted above every id of the plan, so its SEQ is the next one.
    assert_eq!(events[1].minted_from.as_deref(), Some(behind.as_str()));
    assert!(events[1].id > new);
    assert_eq!(events[1].seq, 12);
    assert_eq!(plan.chunks[0].last, events[1].id);
    // Without a stored event of the batch a behind event refuses it (worker-api's rule).
    let plan = plan_append(
        &head(10, &last),
        &[offer(&behind), offer(&new)],
        MS,
        Reserve::default(),
    );
    assert!(plan.refuses());
}

#[test]
fn i309_a_reminted_id_is_the_next_after_last_in_its_millisecond_when_the_clock_is_behind() {
    let last = ulid(MS, 100);
    let offered = ulid(MS - 5_000, 3);
    let id = mint_after(&last, MS - 10_000, &offered);
    assert!(id > last);
    assert_eq!(&id[..10], &last[..10], "the same millisecond as LAST");
    assert_eq!(
        id,
        mint_after(&last, MS - 10_000, &offered),
        "deterministic"
    );
    assert_ne!(id, mint_after(&last, MS - 10_000, &ulid(MS - 5_000, 4)));
    // A clock ahead of LAST takes its own millisecond.
    let later = mint_after(&last, MS + 1, &offered);
    assert!(later > last);
    assert_eq!(&later[..10], &ulid(MS + 1, 0)[..10]);
    // Two behind events of one batch get rising ids.
    let plan = plan_append(
        &head(1, &last),
        &[
            Offer {
                stored: true,
                ..offer(&ulid(MS, 1))
            },
            offer(&ulid(MS, 2)),
            offer(&ulid(MS, 3)),
        ],
        MS - 10_000,
        Reserve::default(),
    );
    let ids: Vec<&str> = plan.chunks[0]
        .events
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(last.as_str() < ids[0] && ids[0] < ids[1]);
}

#[test]
fn i309_chunks_keep_within_100_actions_counting_the_head_status_actions_and_pointers() {
    let ids: Vec<String> = (1..=2000).map(|i| ulid(MS, i)).collect();
    let offers: Vec<Offer> = ids.iter().map(|i| offer(i)).collect();
    let plan = plan_append(&ShardHead::default(), &offers, MS, Reserve::default());
    assert_eq!(
        plan.chunks.len(),
        21,
        "99 events and the head per transaction"
    );
    let mut seq = 0;
    for (k, c) in plan.chunks.iter().enumerate() {
        assert!(c.actions <= TRANSACT_MAX_ACTIONS);
        assert_eq!(c.actions, c.events.len() + 1);
        assert_eq!(c.expect_seq, if k == 0 { None } else { Some(seq) });
        for p in &c.events {
            seq += 1;
            assert_eq!(p.seq, seq);
        }
        assert_eq!(c.seq, seq);
        assert_eq!(c.last, c.events.last().unwrap().id);
    }
    assert_eq!(seq, 2000);
    // A status write in the same transaction takes its actions from the first chunk only.
    let plan = plan_append(
        &ShardHead::default(),
        &offers[..200],
        MS,
        Reserve {
            actions: 2,
            bytes: 10_000,
        },
    );
    assert_eq!(plan.chunks[0].events.len(), 97);
    assert_eq!(plan.chunks[0].actions, 100);
    assert_eq!(plan.chunks[1].events.len(), 99);
    // A re-minted event costs two actions: the event and its pointer.
    let last = ulid(MS, 10_000);
    let mut offers: Vec<Offer> = (1..=60).map(|i| offer(&ulid(MS, i))).collect();
    offers[0].stored = true;
    let plan = plan_append(&head(5, &last), &offers, MS, Reserve::default());
    assert_eq!(plan.behind.len(), 59);
    assert_eq!(
        plan.chunks[0].events.len(),
        49,
        "1 head + 49 x 2 = 99 actions"
    );
    assert_eq!(plan.chunks[0].actions, 99);
    assert!(plan.chunks[0].bytes >= HEAD_BYTES_MAX + 49 * (200 + MINT_POINTER_BYTES_MAX));
}

#[test]
fn i309_chunks_keep_within_4_mb() {
    let offers: Vec<Offer> = (1..=30)
        .map(|i| Offer {
            id: ulid(MS, i),
            bytes: 390 * 1024,
            stored: false,
        })
        .collect();
    let plan = plan_append(&ShardHead::default(), &offers, MS, Reserve::default());
    assert!(plan.chunks.len() >= 3);
    for c in &plan.chunks {
        assert!(c.bytes <= TRANSACT_MAX_BYTES, "{}", c.bytes);
    }
    assert_eq!(
        plan.chunks[0].events.len(),
        10,
        "10 x 390 KB and the head fit 4 MB"
    );
    assert_eq!(
        plan.chunks.iter().map(|c| c.events.len()).sum::<usize>(),
        30
    );
}

#[test]
fn i309_an_absent_head_takes_last_and_base_from_the_newest_stored_key() {
    let tail = ulid(MS, 40);
    let h = ShardHead::from_tail(Some(tail.clone()));
    assert_eq!(h.seq, 0);
    assert!(!h.exists);
    assert_eq!(h.last.as_deref(), Some(tail.as_str()));
    assert_eq!(h.base.as_deref(), Some(tail.as_str()));
    let new = ulid(MS, 41);
    let plan = plan_append(&h, &[offer(&new)], MS, Reserve::default());
    let c = &plan.chunks[0];
    assert_eq!(c.expect_seq, None);
    assert_eq!(c.base.as_deref(), Some(tail.as_str()), "BASE is set once");
    assert_eq!(c.events[0].seq, 1);
    // A head that exists never sets BASE again.
    let plan = plan_append(
        &head(1, &new),
        &[offer(&ulid(MS, 42))],
        MS,
        Reserve::default(),
    );
    assert_eq!(plan.chunks[0].base, None);
    // An empty shard has no BASE.
    assert_eq!(ShardHead::from_tail(None), ShardHead::default());
}

#[test]
fn i309_an_empty_or_all_stored_batch_plans_no_transaction() {
    let plan = plan_append(&ShardHead::default(), &[], MS, Reserve::default());
    assert!(plan.chunks.is_empty());
    let id = ulid(MS, 1);
    let stored = Offer {
        stored: true,
        ..offer(&id)
    };
    let plan = plan_append(&head(1, &id), &[stored], MS, Reserve::default());
    assert!(plan.chunks.is_empty());
    assert_eq!(plan.stored, vec![0]);
}

fn envelope(value: serde_json::Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: ulid(MS, 9),
        run_id: ulid(MS - 1, 1),
        task_id: None,
        agent_id: Some("a1".into()),
        seq: 12,
        ts: "2026-12-18T00:00:00Z".into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline { value },
    }
}

#[test]
fn i309_an_items_size_is_counted_as_dynamodb_counts_it() {
    // Name bytes plus value bytes: a string its UTF-8 bytes, a number one byte per two significant digits and one, a Boolean or null one,
    // a list or map 3 bytes, its elements and one byte per element; the keys and the SEQ attribute (at its widest) count too.
    let small = event_item_bytes(&EventItem {
        envelope: envelope(serde_json::json!({})),
    });
    let big = event_item_bytes(&EventItem {
        envelope: envelope(serde_json::json!({ "t": "\u{e9}".repeat(1000) })),
    });
    // The map gains one element: name "t" (1), the string (2,000 UTF-8 bytes) and the element's byte.
    assert_eq!(big - small, 1 + 2000 + 1);
    let with_number = event_item_bytes(&EventItem {
        envelope: envelope(serde_json::json!({ "n": 123_456 })),
    });
    assert_eq!(with_number - small, 1 + (3 + 1) + 1);
    let with_list = event_item_bytes(&EventItem {
        envelope: envelope(serde_json::json!({ "l": [true, null] })),
    });
    assert_eq!(with_list - small, 1 + (3 + 1 + 1 + 1 + 1) + 1);
    // The keys: PK `EVT#<run>#<shard>`, SK the id, SEQ at its widest (20 digits: 11 bytes).
    let pk = keys::event_pk(&ulid(MS - 1, 1), 0);
    assert!(small > 2 + pk.len() + 2 + 26 + 3 + 11);
}

#[test]
fn i309_a_cancelled_chunk_is_read_by_the_reason_of_each_action() {
    use harness_protocol::store::append::Cancelled;
    let last = ulid(MS, 100);
    // One new event and one behind event (two actions: its put and its pointer) after one own action of the writer.
    let plan = plan_append(
        &head(3, &last),
        &[
            Offer {
                stored: true,
                ..offer(&ulid(MS, 1))
            },
            offer(&ulid(MS, 50)),
            offer(&ulid(MS, 200)),
        ],
        MS,
        Reserve {
            actions: 1,
            bytes: 0,
        },
    );
    let c = &plan.chunks[0];
    assert_eq!(c.actions, 1 + 1 + 1 + 2);
    let ccf = Some("ConditionalCheckFailed");
    let none = Some("None");
    // own, head, put of the new event, put of the re-minted event, its pointer
    assert_eq!(
        c.cancelled(1, &[none, ccf, none, none, none]),
        Cancelled::HeadMoved
    );
    assert_eq!(
        c.cancelled(1, &[None, ccf, None, None, None]),
        Cancelled::HeadMoved,
        "an absent code is no error"
    );
    assert_eq!(
        c.cancelled(1, &[ccf, none, none, none, none]),
        Cancelled::Other,
        "the writer's own condition"
    );
    assert_eq!(
        c.cancelled(1, &[ccf, ccf, none, none, none]),
        Cancelled::Other
    );
    assert_eq!(
        c.cancelled(1, &[none, none, ccf, none, none]),
        Cancelled::Stored(vec![2]),
        "the new event (offer 2) is stored"
    );
    assert_eq!(
        c.cancelled(1, &[none, ccf, none, none, ccf]),
        Cancelled::Stored(vec![1]),
        "the pointer of offer 1 exists"
    );
    assert_eq!(
        c.cancelled(1, &[none, Some("TransactionConflict"), none, none, none]),
        Cancelled::Other
    );
    assert_eq!(
        c.cancelled(1, &[none, none, none]),
        Cancelled::Other,
        "a reason list of another length"
    );
    assert_eq!(
        c.cancelled(1, &[none, none, none, none, none]),
        Cancelled::Other,
        "no failed condition"
    );
}
