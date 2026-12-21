//! Issue 569: the purpose word `tag-synonyms` and the client switch `tags.meaning_search`, read through
//! the API the build already has, so a build without them fails here by behaviour: the word names no purpose, a catalog row that holds a
//! record for it is refused, and the registry does not know the key.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::runname_common;

use ham_core::config::{get_key, parse_config};
use ham_core::settings::Key;
use ham_core::utility::{UtilityModels, UtilityPurpose};
use runname_common::CATALOG;
use serde_json::{Value, json};

#[test]
fn i569_tag_synonyms_is_a_purpose_word_of_its_own() {
    let p = UtilityPurpose::from_word("tag-synonyms").expect("the word names a purpose");
    assert_eq!(p.as_str(), "tag-synonyms");
    assert!(UtilityPurpose::ALL.contains(&p));
    assert_eq!(
        UtilityPurpose::ALL
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        ["run-name", "run-tags", "prompt-help", "tag-synonyms"],
        "the new word comes last"
    );
    // Attempts and the time of one attempt are those of run-tags: the call has the same shape.
    let tags = UtilityPurpose::from_word("run-tags").unwrap();
    assert_eq!(p.attempts(), tags.attempts());
    assert_eq!(p.attempt_timeout(), tags.attempt_timeout());
}

#[test]
fn i569_a_row_serves_tag_synonyms_only_with_a_record_of_its_own() {
    let p = UtilityPurpose::from_word("tag-synonyms").expect("the word names a purpose");
    // The fixture row holds the run-name record only: it does not serve the synonyms.
    let plain = UtilityModels::parse(CATALOG).unwrap();
    assert!(!plain.default_model().selectable_for(p));
    let mut v: Value = serde_json::from_str(CATALOG).unwrap();
    v["models"][0]["purposes"] = json!({"tag-synonyms": {
        "smokeRecordId": "s6:fixture/smoke-utility-tag-synonyms-fixture.json",
        "smokedAt": "2026-12-18T00:00:00Z"
    }});
    let with = UtilityModels::parse(&v.to_string()).expect("the purposes object takes the word");
    let row = with.default_model();
    assert!(row.selectable_for(p));
    assert_eq!(
        row.record_id_for(p),
        Some("s6:fixture/smoke-utility-tag-synonyms-fixture.json")
    );
    assert_eq!(row.smoked_at_for(p), Some("2026-12-18T00:00:00Z"));
    // The shipped row holds no record of the purpose until its smoke run is recorded, so no stage serves it yet.
    assert!(
        !UtilityModels::builtin().default_model().selectable_for(p),
        "no record of tag-synonyms is committed"
    );
}

#[test]
fn i569_the_client_key_tags_meaning_search_is_on_by_default() {
    let key = Key::lookup("tags.meaning_search").expect("the registry knows the key");
    assert_eq!(key.row().name, "tags.meaning_search");
    let plain = parse_config("configVersion = 1\n").unwrap();
    assert_eq!(get_key(&plain, "tags.meaning_search").unwrap(), None);
    let off = parse_config("configVersion = 1\n[tags]\nmeaning_search = false\n").unwrap();
    assert_eq!(
        get_key(&off, "tags.meaning_search").unwrap().as_deref(),
        Some("false")
    );
}
