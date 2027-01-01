//! Issue 135: the routes of a model, as a person reads them. `ham models --server` lists each model's route in the stage's order with its
//! profile kind, its Region and whether it has a smoke record, and names what the stage's answer lacks (the other profiles a run may switch
//! to). The run screen names the Region of the route a run is on after a switch, from this client's compiled list.
#![allow(clippy::unwrap_used)]

use ham_core::models::builtin_catalog;
use ham_core::route_list::{ROUTES_GAP, profile_kind, region_line, routes_block, routes_json};

#[test]
fn i135_the_profile_kind_is_read_from_the_id() {
    assert_eq!(profile_kind("us.openai.gpt-6.1-sol"), "us. profile");
    assert_eq!(profile_kind("eu.anthropic.claude-opus-5-5"), "eu. profile");
    assert_eq!(
        profile_kind("global.anthropic.claude-sonnet-5-5"),
        "global. profile, may serve from any Region"
    );
    assert_eq!(
        profile_kind("aws-mantle/openai.gpt-6.2-sol"),
        "Mantle route"
    );
    assert_eq!(
        profile_kind("anthropic.claude-opus-5-5"),
        "in-Region model id"
    );
    // Every geo prefix, so the one list of the crate loses none.
    for p in ["us", "us-gov", "eu", "apac", "jp", "au", "ca"] {
        assert_eq!(
            profile_kind(&format!("{p}.anthropic.claude-opus-5-5")),
            format!("{p}. profile")
        );
    }
}

#[test]
fn i135_the_routes_block_lists_every_row_in_the_stages_order_with_its_region_and_smoke_record() {
    let mut list = builtin_catalog().list();
    list.models[1].region = "us-west-2".into();
    list.models[1].selectable = false;
    list.models.iter_mut().for_each(|m| m.more_regions.clear());
    let block = routes_block(&list);
    let rows: Vec<&str> = block
        .lines()
        .filter(|l| list.models.iter().any(|m| l.contains(m.id.as_str())))
        .collect();
    assert_eq!(rows.len(), list.models.len(), "{block}");
    for (row, m) in rows.iter().zip(&list.models) {
        assert!(
            row.contains(m.id.as_str()) && row.contains(m.region.as_str()),
            "{row}"
        );
        assert!(row.contains(&profile_kind(&m.id)), "{row}");
    }
    assert!(
        rows[1].contains("us-west-2") && rows[1].contains("no smoke record"),
        "{block}"
    );
    assert!(
        rows[0].contains("smoke record") && !rows[0].contains("no smoke record"),
        "{block}"
    );
    assert!(block.contains(ROUTES_GAP), "{block}");
    assert!(ROUTES_GAP.contains("other profiles"), "{ROUTES_GAP}");
}

#[test]
fn i135_the_routes_json_carries_each_route_in_order() {
    let mut list = builtin_catalog().list();
    list.models.iter_mut().for_each(|m| m.more_regions.clear());
    let v = routes_json(&list);
    let routes = v.as_array().unwrap();
    assert_eq!(routes.len(), list.models.len());
    for (r, m) in routes.iter().zip(&list.models) {
        assert_eq!(r["id"], m.id.as_str());
        assert_eq!(r["region"], m.region.as_str());
        assert_eq!(r["profile"], profile_kind(&m.id).as_str());
        assert_eq!(r["smokeRecord"], m.selectable);
        assert!(r["engine"].is_string(), "{r}");
    }
}

#[test]
fn i135_the_region_line_names_the_region_and_kind_of_a_listed_route_and_says_when_it_is_not_listed()
{
    assert_eq!(
        region_line("us.anthropic.claude-sonnet-5-5"),
        "us-east-1 (us. profile)"
    );
    assert_eq!(
        region_line("global.openai.gpt-6.1-sol"),
        "us-east-1 (global. profile, may serve from any Region)"
    );
    assert_eq!(
        region_line("us.example.model-9"),
        "not in this ham's model list (us. profile)"
    );
}
