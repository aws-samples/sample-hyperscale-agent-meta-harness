//! The first prompt of a run is the goal the engine works toward, and one member of the `goal` object keeps the
//! fixed goal text of the releases before.
//!
//! One thing changed on the wire: `GoalOptions` takes the member `promptAsGoal`. Absent and `true` leave the worker's default, which
//! makes the goal from the run's own first prompt; `false` gives the engine the fixed goal text. A `goal` object without the member is
//! byte for byte the object of protocol 1.65.0, and [`check_goal`] takes the member as it is. `ham` sends only `false`.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{GoalOptions, check_goal};
use serde_json::{Value, json};

fn goal(v: Value) -> Result<GoalOptions, serde_json::Error> {
    serde_json::from_value(v)
}

fn start(goal: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    serde_json::from_value(json!({
        "prompt": "Return every word in upper case.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
        "goal": goal,
    }))
}

#[test]
fn b869_the_protocol_is_1_77_0() {
    assert_eq!(PROTOCOL_VERSION, "1.77.0");
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.77.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.77.0");
}

#[test]
fn b869_goal_options_take_prompt_as_goal() {
    // `false` goes in and comes out under its wire name, and the one check of the member takes it.
    let off = goal(json!({"enabled": true, "promptAsGoal": false})).expect("the member is known");
    assert_eq!(
        serde_json::to_value(off).unwrap(),
        json!({"enabled": true, "promptAsGoal": false})
    );
    assert_eq!(check_goal(&off), Ok(()));
    assert!(
        off.has_limits(),
        "the member says something beyond the switch"
    );
    assert_ne!(off, GoalOptions::switch(true));

    // `true` is a member too: it says what the default is, and it comes out as it went in.
    let on = goal(json!({"enabled": true, "promptAsGoal": true})).unwrap();
    assert_eq!(
        serde_json::to_value(on).unwrap(),
        json!({"enabled": true, "promptAsGoal": true})
    );
    assert_eq!(check_goal(&on), Ok(()));
    assert!(on.has_limits());

    // With the loop off the member is still a member the check takes: nothing reads it then.
    let loop_off = goal(json!({"enabled": false, "promptAsGoal": false})).unwrap();
    assert_eq!(check_goal(&loop_off), Ok(()));

    // It rides beside the other members of the object and in a whole start request.
    let both = goal(json!({"enabled": true, "outsideCheckoutNote": false, "promptAsGoal": false}))
        .unwrap();
    assert_eq!(
        serde_json::to_string(&both).unwrap(),
        "{\"enabled\":true,\"outsideCheckoutNote\":false,\"promptAsGoal\":false}"
    );
    let request = start(json!({"enabled": true, "promptAsGoal": false})).unwrap();
    assert_eq!(
        serde_json::to_value(&request).unwrap()["goal"],
        json!({"enabled": true, "promptAsGoal": false})
    );

    // Only a switch is a value, and only the wire name is a name.
    for bad in [json!("no"), json!(0), json!([])] {
        assert!(
            goal(json!({"enabled": true, "promptAsGoal": bad})).is_err(),
            "{bad}"
        );
    }
    assert!(goal(json!({"enabled": true, "prompt_as_goal": false})).is_err());
}

#[test]
fn b869_a_goal_without_the_member_is_the_goal_of_1_65_0() {
    // Absent in, absent out: the bytes of protocol 1.65.0.
    let plain = goal(json!({"enabled": true})).unwrap();
    assert_eq!(serde_json::to_string(&plain).unwrap(), "{\"enabled\":true}");
    assert!(!plain.has_limits());
    assert_eq!(plain, GoalOptions::switch(true));
    assert_eq!(goal(json!({"enabled": false})).unwrap(), GoalOptions::OFF);
    assert_eq!(
        serde_json::to_string(&GoalOptions::OFF).unwrap(),
        "{\"enabled\":false}"
    );
    // A request that names no goal at all stays the request it was.
    let none: StartDirectRunRequest = serde_json::from_value(json!({
        "prompt": "Return every word in upper case.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_string(&none).unwrap(),
        "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}"
    );
}

#[test]
fn b869_the_member_is_in_the_public_api_document_and_nowhere_required() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let options = &docs["openapi-v1.json"]["components"]["schemas"]["GoalOptions"];
    assert!(
        options["properties"]["promptAsGoal"].is_object(),
        "{options}"
    );
    let required: Vec<&str> = options["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(required, ["enabled"], "the member is optional");
}
